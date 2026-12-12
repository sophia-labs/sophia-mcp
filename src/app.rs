//! The `sophia-mcp` program: build the backend from a parsed [`Cli`] and
//! serve MCP over stdio. Shared by the `sophia-mcp` binary and `sophia mcp`.

use std::sync::Arc;
use std::time::Duration;

use anyhow::Context;

use crate::backend::{
    self, AuthHeaders, Backend, ComposedBackend, GatewayBackend, GatewayOptions, LocalGarden,
    ModeBackend, ModeOptions, RemoteHttp,
};
use crate::config::{Cli, Command};
use crate::server;
use crate::update;

/// Logs go to stderr ONLY — stdout is the MCP channel (and, for the `sophia`
/// verbs, their result). `SOPHIA_MCP_LOG` overrides `default`.
pub fn init_tracing(default: &str) {
    let _ = tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_env("SOPHIA_MCP_LOG")
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new(default)),
        )
        .try_init();
}

/// Everything `sophia-mcp` (and `sophia mcp`) does after parsing.
pub async fn run(cli: Cli) -> anyhow::Result<()> {
    match cli.command {
        Some(Command::Update { check }) => return run_update(check).await,
        Some(Command::Home { json }) => return print_home(&cli, json),
        None => {}
    }
    // Non-blocking, at most once a day, stderr only (stdout is the MCP channel).
    tokio::spawn(async {
        update::startup_check().await;
    });
    let sub_specs = cli.resolved_subs().context("parsing --sub / --sub-token")?;
    let mut backend = build_backend(&cli).await?;
    if !sub_specs.is_empty() {
        let prefixes: Vec<&str> = sub_specs.iter().map(|s| s.prefix.as_str()).collect();
        tracing::info!(subs = ?prefixes, "composing sub-MCPs above the primary backend");
        let composed = ComposedBackend::compose(
            backend,
            sub_specs,
            Duration::from_secs(cli.request_timeout.max(1)),
            cli.allow_insecure_http,
        )
        .await?;
        tracing::info!(subs = ?composed.sub_prefixes(), "sub-MCPs composed (see above for which are up)");
        backend = Arc::new(composed);
    }

    if let Some(graph_id) = cli.graph.as_deref() {
        let options = ModeOptions {
            cache_ttl: Duration::from_millis(cli.mode_cache_ttl_ms),
            poll_interval: Duration::from_millis(cli.resolved_mode_poll_ms()),
        };
        match ModeBackend::new(backend.clone(), graph_id, cli.agent_id.as_deref(), options) {
            Ok(modes) => {
                tracing::info!(
                    graph_id,
                    preset_agent = cli.agent_id.as_deref(),
                    "agent declaration + live MCP modes available"
                );
                backend = modes;
            }
            Err(e) if cli.agent_id.is_some() => return Err(e),
            Err(e) => tracing::warn!("agent declaration unavailable: {e:#}"),
        }
    } else if cli.agent_id.is_some() {
        anyhow::bail!("--agent-id requires --graph");
    }

    let profile =
        crate::backend::profile::Profile::parse(&cli.tools).map_err(anyhow::Error::msg)?;
    if profile != crate::backend::profile::Profile::All {
        tracing::info!(
            profile = profile.name(),
            "MCP tool profile: tools/list filtered, other tools refused"
        );
    }
    backend = crate::backend::profile::ProfileBackend::wrap(backend, profile);

    tracing::info!("sophia-mcp proxy ready; serving MCP over stdio");
    let served = serve_until_shutdown(backend.clone()).await;
    // Runs on every way out of the session: stdin closed, SIGINT, SIGTERM,
    // or a stdio error. Only an --ephemeral engine is stopped.
    backend.shutdown().await;
    served
}

/// `sophia-mcp home [--json]`: the resolved home and the rule that chose it.
/// Not an MCP session, so stdout is free. Reads only.
pub fn print_home(cli: &Cli, json: bool) -> anyhow::Result<()> {
    let resolved = cli.resolved_home()?;
    if json {
        let out = serde_json::json!({
            "home": resolved.dir.display().to_string(),
            "rule": resolved.rule.id(),
            "reason": resolved.rule.describe(),
        });
        println!("{out}");
    } else {
        println!("{}", resolved.dir.display());
        println!("  chosen because: {}", resolved.rule.describe());
    }
    Ok(())
}

/// `sophia-mcp update [--check]`. Not an MCP session, so stdout is free.
pub async fn run_update(check_only: bool) -> anyhow::Result<()> {
    let exe = std::env::current_exe().context("locating the running sophia-mcp binary")?;
    let base = update::release_base();
    let current = update::CURRENT_VERSION;
    match update::run_update(&base, &exe, current, check_only).await? {
        update::UpdateOutcome::UpToDate { latest } => {
            println!("sophia-mcp {current} is up to date (latest release: {latest})");
        }
        update::UpdateOutcome::Available { latest } => {
            println!("{}", update::notice(&latest, current));
        }
        update::UpdateOutcome::Installed {
            latest,
            replaced,
            skipped,
        } => {
            for r in &replaced {
                println!(
                    "{} updated {current} -> {latest} at {}",
                    r.name,
                    r.path.display()
                );
            }
            for s in &skipped {
                println!("not updated: {s}");
            }
            println!("(restart MCP clients to pick it up)");
        }
    }
    Ok(())
}

/// MCP clients commonly terminate stdio servers with SIGTERM rather than
/// closing stdin. Return on any of them so `main` can call
/// `Backend::shutdown` (which stops an `--ephemeral` engine gracefully).
pub async fn serve_until_shutdown(backend: Arc<dyn Backend>) -> anyhow::Result<()> {
    #[cfg(unix)]
    {
        let mut terminate =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
        tokio::select! {
            result = server::serve_stdio(backend) => result,
            result = tokio::signal::ctrl_c() => result.map_err(Into::into),
            _ = terminate.recv() => Ok(()),
        }
    }
    #[cfg(not(unix))]
    {
        tokio::select! {
            result = server::serve_stdio(backend) => result,
            result = tokio::signal::ctrl_c() => result.map_err(Into::into),
        }
    }
}

pub async fn build_backend(cli: &Cli) -> anyhow::Result<Arc<dyn Backend>> {
    if cli.is_local() {
        if cli.has_extra_header_config() {
            tracing::warn!(
                "--header, SOPHIA_MCP_HEADERS and --cf-access-client-* apply only to a remote --backend; ignored for local"
            );
        }
        let home = cli.resolved_home()?;
        let opts = backend::local::LocalGardenOptions {
            home: home.dir.clone(),
            garden_bin: cli.garden_bin.clone(),
            port: cli.local_port,
            health_timeout: Duration::from_secs(cli.local_health_timeout),
            request_timeout: Duration::from_secs(cli.request_timeout.max(1)),
            ephemeral: cli.ephemeral,
            token: cli.token.clone(),
            agent: cli
                .agent_header()
                .and_then(|(_, value)| value.to_str().ok().map(str::to_string)),
        };
        tracing::info!(
            home = %home.dir.display(),
            rule = home.rule.id(),
            ephemeral = cli.ephemeral,
            "backend: LOCAL engine for the Sophia home ({})",
            home.rule.describe()
        );
        let local = LocalGarden::start(opts)
            .await
            .context("reaching the local engine")?;
        tracing::info!(attachment = ?local.attachment(), mcp_url = local.mcp_url(), "local engine ready");
        return Ok(Arc::new(local));
    }

    // REMOTE backend: a URL to an existing backend's MCP endpoint.
    let mut extra = cli
        .resolved_extra_headers()
        .context("reading --header / SOPHIA_MCP_HEADERS / --cf-access-client-*")?;
    // --agent: the claimed label, sent on every request (a --header of the same name wins).
    if let Some((name, value)) = cli.agent_header() {
        if !extra.iter().any(|(seen, _)| *seen == name) {
            extra.push((name, value));
        }
    }
    if !extra.is_empty() {
        let names: Vec<&str> = extra.iter().map(|(name, _)| name.as_str()).collect();
        tracing::info!(headers = ?names, "sending extra headers to the backend only (values not logged)");
    }
    let credential = cli
        .resolved_credential()
        .context("reading --api-key / --token")?;
    let auth = AuthHeaders {
        bearer: credential.bearer.clone(),
        on_behalf_of: cli.on_behalf_of.clone(),
        user_id: cli.user_id.clone(),
        // Remote endpoints (gateway / hosted) don't enforce a loopback Origin.
        origin: None,
        // Only this backend's client carries them: sub-MCPs build their own.
        extra,
    };
    // A personal key may leave the owner out: the listing names it.
    let owner_graph = match (cli.owner.as_deref(), cli.graph.as_deref()) {
        (owner, Some(graph)) if owner.is_some() || credential.is_api_key => Some((owner, graph)),
        _ => None,
    };
    if let Some((owner, graph)) = owner_graph {
        let opts = GatewayOptions {
            activation_timeout: Duration::from_secs(cli.activation_timeout),
            activation_poll: Duration::from_secs(cli.activation_poll.max(1)),
            request_timeout: Duration::from_secs(cli.request_timeout.max(1)),
            unified_mcp_fallback: cli.unified_mcp_fallback,
            allow_insecure_http: cli.allow_insecure_http,
            kick_on_connect: cli.warm,
            // The door refuses a personal key on `activate`; the MCP request
            // is the wake.
            use_activate: !credential.is_api_key,
            catalog_cache: cli.resolved_cache_dir(),
            // The door answers a key 403 on /control/mcp: go on without it.
            control_optional: credential.is_api_key,
        };
        let gateway = Arc::new(
            GatewayBackend::connect_for_graph(&cli.backend, owner, graph, auth, opts)
                .await
                .context("discovering owner-scoped remote graph through the gateway")?,
        );
        tracing::info!(
            url = %gateway.mcp_url_for(graph),
            control = %gateway.control_url(),
            owner = gateway.owner(),
            graph,
            warm = cli.warm,
            "backend: REMOTE gateway (control tools + bound graph, graph_id routing)"
        );
        // Lazy by default (cloud-4 M1): connecting probed the control plane
        // only, and the first graph tool call wakes the cell. `--warm` wakes
        // it now, in the background, so the stdio `initialize` handshake
        // still answers immediately.
        if cli.warm {
            let warm = Arc::clone(&gateway);
            tokio::spawn(async move {
                if let Err(e) = warm.warm().await {
                    tracing::warn!("bound graph not routable yet: {e:#}");
                }
            });
        }
        return Ok(gateway);
    }

    // Preserve direct Garden loopback/sidecar interoperability. A cloud-2
    // gateway base is never allowed through this compatibility branch: it
    // must bind an explicit owner tuple and prove discovery first.
    let direct = cli.backend.trim_end_matches('/');
    if direct.ends_with("/mcp") && !direct.contains("/g/") {
        let remote = RemoteHttp::new(
            direct,
            auth,
            Duration::from_secs(cli.request_timeout.max(1)),
            cli.allow_insecure_http,
        )
        .context("connecting to direct Garden MCP")?;
        tracing::info!(url = %remote.mcp_url(), "backend: REMOTE direct Garden MCP");
        return Ok(Arc::new(remote));
    }
    Err(anyhow::anyhow!(
        "remote gateways require both --owner user:<subject> and --graph (with --api-key, --graph alone is enough); only an explicit direct /mcp endpoint may omit them"
    ))
}
