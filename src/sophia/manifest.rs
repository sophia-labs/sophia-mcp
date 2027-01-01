//! The commands manifest: the one description of every `sophia` verb.
//!
//! It is the source of each verb's `--help` line (see [`apply`]), of
//! `sophia commands --json` and of the agent skill `sophia skill` writes. A
//! test checks that clap's command tree and this list name exactly the same
//! verbs, and that every proof id names a check that exists in
//! `conformance/`.
//!
//! Shape (`sophia.commands/1`): `{"schema", "version", "commands": [{"path",
//! "summary", "hosts", "json", "exitCodes", "proofs", "example"}]}`.
//! `hosts`: `local` (acts on this machine's home), `door` (works against any
//! address). `proofs`: `<suite>/<check>` as `conformance/prove.mjs` prints
//! them in its JSON lines; empty means no check exercises the verb yet, and
//! its help says `(unproven)`. `exitCodes` leaves out 2 (usage), which every
//! verb can return.

use serde_json::{json, Value};

pub const SCHEMA: &str = "sophia.commands/1";

pub struct Spec {
    pub path: &'static [&'static str],
    pub summary: &'static str,
    pub hosts: &'static [&'static str],
    pub json: bool,
    pub exit_codes: &'static [i32],
    pub proofs: &'static [&'static str],
    pub example: &'static str,
}

const L: &[&str] = &["local"];
const D: &[&str] = &["door"];
const LD: &[&str] = &["local", "door"];
const NONE: &[&str] = &[];
const C01: &[i32] = &[0, 1];
const C0134: &[i32] = &[0, 1, 3, 4];

/// `home/resolver-client-<case>` for every case in
/// `conformance/home/resolver-cases.json`, and the coverage check.
const HOME_PROOFS: &[&str] = &[
    "home/resolver-client-empty-home-is-default",
    "home/resolver-client-legacy-mcp-profile-beats-default",
    "home/resolver-client-app-data-beats-legacy-mcp-profile",
    "home/resolver-client-app-data-follows-xdg-data-home",
    "home/resolver-client-xdg-set-hides-dot-local-share",
    "home/resolver-client-home-sophia-beats-app-data",
    "home/resolver-client-a-file-named-sophia-is-not-a-home",
    "home/resolver-client-garden-profile-dir-beats-home-sophia",
    "home/resolver-client-sophia-mcp-profile-dir-beats-garden-profile-dir",
    "home/resolver-client-sophia-home-beats-sophia-mcp-profile-dir",
    "home/resolver-client-flag-beats-sophia-home",
    "home/resolver-client-blank-env-counts-as-unset",
    "home/resolver-client-tilde-in-env-expands-to-home",
    "home/resolver-client-env-home-need-not-exist-and-is-not-created",
    "home/resolver-cases-cover-every-client-rule",
];

pub const COMMANDS: &[Spec] = &[
    // The daily loop first: the skill lists verbs in this order.
    Spec {
        path: &["find"],
        summary: "Search document text in a graph: lexical, no embedding service needed; --semantic adds the engine's semantic index when one is built, and says whether it was used",
        hosts: LD,
        json: true,
        exit_codes: C0134,
        proofs: &[
            "daily/find-lexical-finds-the-words",
            "daily/find-semantic-says-whether-the-index-answered",
            "daily/find-viewer-can-search",],
        example: "sophia find heron --json",
    },
    Spec {
        path: &["run"],
        summary: "Run a plan document on Sophia Compute as it is now (reading it is the approval; --digest pins what you read); --model provider/model; --follow watches it to the end",
        hosts: D,
        json: true,
        exit_codes: C0134,
        proofs: &[],
        example: "sophia run shop-note-points --model llamacpp/qwen3.8-27b --follow",
    },
    Spec {
        path: &["follow"],
        summary: "Watch a run until it ends: each change on stderr as it happens, the end on stdout; exit 0 when it completed, 1 when it failed or was stopped",
        hosts: D,
        json: true,
        exit_codes: C0134,
        proofs: &[],
        example: "sophia follow wfr-mxqr14sp-ln6zoe",
    },
    Spec {
        path: &["results"],
        summary: "Every item a run handed back, by step, with the model that made it (readable while it runs); --step narrows to one step",
        hosts: D,
        json: true,
        exit_codes: C0134,
        proofs: &[],
        example: "sophia results wfr-mxqr14sp-ln6zoe --json",
    },
    Spec {
        path: &["runs"],
        summary: "Recent runs: status, plan, models, tokens and items; --doc narrows to one plan's runs",
        hosts: D,
        json: true,
        exit_codes: C0134,
        proofs: &[],
        example: "sophia runs --doc shop-note-points",
    },
    Spec {
        path: &["stop"],
        summary: "Stop a run now: its live sittings end and no more start; --reason is recorded",
        hosts: D,
        json: true,
        exit_codes: C0134,
        proofs: &[],
        example: "sophia stop wfr-mxqr14sp-ln6zoe --reason 'wrong model'",
    },
    Spec {
        path: &["doc", "read"],
        summary: "Print a document (markdown, or --format xml) and nothing else; --at <snapshot> prints that snapshot (--format xml where the engine sends the stored document, else exit 3)",
        hosts: LD,
        json: true,
        exit_codes: C0134,
        proofs: &[
            "daily/doc-read-prints-the-whole-paged-document-and-nothing-else",
            "daily/doc-read-closed-pipe-exits-0",
            "daily/doc-read-missing-id-exits-1",
            "daily/doc-read-viewer-gets-the-same",],
        example: "sophia doc read d1",
    },
    Spec {
        path: &["doc", "write"],
        summary: "Create or replace a document from stdin or --file (text only, up to 8 MiB); says which happened",
        hosts: LD,
        json: true,
        exit_codes: C0134,
        proofs: &[
            "daily/doc-write-says-created-then-replaced",
            "daily/doc-read-pipe-doc-write-is-byte-identical",
            "daily/doc-write-refuses-nul-bytes",
            "daily/doc-write-refuses-invalid-utf8",
            "daily/doc-write-refuses-more-than-8-mib",
            "daily/doc-write-viewer-exits-4-writes-nothing",],
        example: "sophia doc write d1 --title Notes < notes.md",
    },
    Spec {
        path: &["doc", "append"],
        summary: "Append to a document from stdin or --file",
        hosts: LD,
        json: true,
        exit_codes: C0134,
        proofs: &[
            "daily/doc-append-lands-last",
            "daily/doc-append-missing-id-exits-1-pointing-to-doc-write",
            "daily/doc-append-viewer-exits-4",
            "daily/adversarial-two-appends-racing",],
        example: "echo 'one more line' | sophia doc append d1",
    },
    Spec {
        path: &["doc", "ls"],
        summary: "The graph's documents (--folder for one folder)",
        hosts: LD,
        json: true,
        exit_codes: C0134,
        proofs: &[
            "daily/doc-ls-lists-every-document-across-pages",
            "daily/doc-ls-folder-lists-only-that-folder",
            "daily/doc-ls-viewer-can-list",],
        example: "sophia doc ls --json",
    },
    Spec {
        path: &["query"],
        summary: "Run SPARQL against a graph, passed through untouched; a table on a terminal, the engine's JSON with --json",
        hosts: LD,
        json: true,
        exit_codes: C0134,
        proofs: &[
            "daily/query-json-is-the-engines-sparql-result",
            "daily/query-zero-rows-without-graph-hints-on-stderr-only",],
        example: "sophia query 'SELECT ?d ?t WHERE { GRAPH ?g { ?d <http://purl.org/dc/terms/title> ?t } }'",
    },
    Spec {
        path: &["doc", "rm"],
        summary: "Delete a document (needs --yes)",
        hosts: LD,
        json: true,
        exit_codes: C0134,
        proofs: &[
            "daily/doc-rm-needs-yes-then-deletes",
            "daily/doc-rm-viewer-exits-4",],
        example: "sophia doc rm d1 --yes",
    },
    Spec {
        path: &["doc", "history"],
        summary: "A document's snapshots, newest first: id, time, characters added and removed, measured size; a revision that removed the whole content is marked WIPE",
        hosts: LD,
        json: true,
        exit_codes: C0134,
        proofs: &[
            "recovery/doc-history-marks-the-wipe",
            "recovery/doc-read-at-prints-exactly-the-lost-text",
        ],
        example: "sophia doc history d1 --json",
    },
    Spec {
        path: &["doc", "restore"],
        summary: "Write a snapshot back as a new revision (history is kept): its stored XML where the engine sends it (block ids and formatting kept), else markdown (block ids change); `route` says which. Without --yes: a preview with its revision and the confirming command, exit 2; --yes --revision <n> writes only while the note is still at n; --yes alone only replaces an empty note",
        hosts: LD,
        json: true,
        exit_codes: C0134,
        proofs: &[
            "recovery/doc-restore-without-yes-previews-and-changes-nothing",
            "recovery/doc-restore-yes-brings-the-text-back",
            "recovery/restoring-an-empty-snapshot-is-refused",
            "recovery/restore-then-pull-holds-on-the-newest-engine",
        ],
        example: "sophia doc restore d1 --at snapshot-1795894460149-e50a8d04 --yes --revision 3",
    },
    Spec {
        path: &["graph", "use"],
        summary: "Make a graph the default for this door (--graph and SOPHIA_GRAPH override)",
        hosts: LD,
        json: true,
        exit_codes: C0134,
        proofs: &[
            "daily/local-graph-use-sets-the-default",
            "daily/door-graph-use-sets-the-default",
            "daily/local-graph-flag-and-env-override-the-default",
            "daily/door-graph-use-of-an-unlisted-graph-exits-1-stores-nothing",
            "daily/no-graph-chosen-exits-2-and-lists-graphs",],
        example: "sophia graph use notes",
    },

    Spec {
        path: &["mcp"],
        summary: "Serve MCP over stdio for an agent: exactly sophia-mcp, same flags; --tools daily|read lists about ten tools instead of ~134",
        hosts: LD,
        json: false,
        exit_codes: C01,
        proofs: &[
            "verbs/sophia-mcp-verb-answers-as-sophia-mcp-does","cli/mcp-over-stdio-lists-same-graph"],
        example: "sophia mcp --tools daily",
    },
    Spec {
        path: &["mcp", "update"],
        summary: "Replace sophia and sophia-mcp, side by side, each with its own binary from the newest release (checksum-verified, atomic per file; the old pair stays if anything fails)",
        hosts: NONE,
        json: false,
        exit_codes: C01,
        proofs: &[
            "update/mcp-update-check-reports-the-newer-version",
            "update/mcp-update-installs-the-verified-release",
            "update/mcp-update-refuses-a-tampered-archive",],
        example: "sophia mcp update --check",
    },
    Spec {
        path: &["mcp", "home"],
        summary: "Print the home sophia-mcp would use, and the rule that chose it",
        hosts: L,
        json: true,
        exit_codes: C01,
        proofs: &[
            "verbs/mcp-home-agrees-with-home",
        ],
        example: "sophia mcp home --json",
    },
    Spec {
        path: &["home"],
        summary: "Print the Sophia home and the rule that chose it",
        hosts: L,
        json: true,
        exit_codes: C01,
        proofs: HOME_PROOFS,
        example: "sophia home --json",
    },
    Spec {
        path: &["up"],
        summary: "Attach to the home's engine or start it (fetching one if none is installed), then print the link",
        hosts: L,
        json: true,
        exit_codes: C01,
        proofs: &[
            "cli/up-starts-one-engine",
            "cli/second-up-attaches-same-pid",
            "cli/up-withholds-key-when-not-a-terminal",
            "cli/up-then-bare-serve-same-home",
            "fresh/up-starts-the-engine",
        ],
        example: "sophia up --json",
    },
    Spec {
        path: &["down"],
        summary: "Stop the engine serving this home (SIGTERM, up to 20 s), only once it is confirmed",
        hosts: L,
        json: true,
        exit_codes: C01,
        proofs: &["cli/down-stops-engine", "fresh/down-stops-the-engine"],
        example: "sophia down --json",
    },
    Spec {
        path: &["status"],
        summary: "Home, engine, versions and number of graphs; starts nothing",
        hosts: L,
        json: true,
        exit_codes: C01,
        proofs: &["cli/status-shows-engine", "cli/status-after-down-shows-no-engine"],
        example: "sophia status --json",
    },
    Spec {
        path: &["call"],
        summary: "One MCP tool call through a door (--graph for one graph's address)",
        hosts: LD,
        json: true,
        exit_codes: C0134,
        proofs: &[
            "cli/call-create-graph-then-list",
            "fresh/first-graph-created",
            "door/cli-door-call-graph-writes-then-reads",
            "door/cli-door-call-naming-another-graph-exits-4",
            "door/cli-door-viewer-reads",
            "door/cli-door-viewer-write-exits-4",
            "door/cli-door-closed-pipe-exits-0",
        ],
        example: "sophia call read_document --graph notes '{\"document_id\":\"d1\"}' --json",
    },
    Spec {
        path: &["doctor"],
        summary: "Look for problems; each finding has a severity and a one-line fix. --wiped [--graph g | --all-graphs] [--door d] [--ledger] lists documents the 0.1.4 engine wiped, each with the snapshot and the restore command (exit 0 when none, 1 when some)",
        hosts: LD,
        json: true,
        exit_codes: C01,
        proofs: &["cli/doctor-on-clean-home", "fresh/doctor-on-the-fresh-machine"],
        example: "sophia doctor --json",
    },
    Spec {
        path: &["token", "new"],
        summary: "Mint a token (viewer, editor or owner), shown once; --graph limits it to graphs, --expires 90s|10m|12h|30d sets its life; --door mints through a door's /me/api-keys",
        hosts: LD,
        json: true,
        exit_codes: C0134,
        proofs: &["cli/token-new-viewer"],
        example: "sophia token new --label agent --role editor --graph notes --expires 12h --json",
    },
    Spec {
        path: &["token", "ls"],
        summary: "List the home's tokens (or a door's with --door), never their secrets",
        hosts: LD,
        json: true,
        exit_codes: C0134,
        proofs: &["cli/token-ls-lists-without-secrets"],
        example: "sophia token ls --json",
    },
    Spec {
        path: &["token", "revoke"],
        summary: "Revoke a token by id or a unique prefix (at a door with --door)",
        hosts: LD,
        json: true,
        exit_codes: C0134,
        proofs: &["cli/token-revoke-takes-effect"],
        example: "sophia token revoke 0dec7262 --json",
    },
    Spec {
        path: &["connect"],
        summary: "Mint a token for a harness and write its MCP configuration (claude: ./.mcp.json); --skill writes the agent skill, --tools sets the server's tool profile, --remove undoes",
        hosts: L,
        json: true,
        exit_codes: C01,
        proofs: &[
            "cli/connect-claude-writes-a-working-mcp-json",
            "fresh/connect-claude-entry-answers",
        ],
        example: "sophia connect claude --skill --tools daily --json",
    },
    Spec {
        path: &["open"],
        summary: "Bring the engine up and open the link in a browser (or print it, key withheld)",
        hosts: L,
        json: true,
        exit_codes: C01,
        proofs: &[
            "verbs/open-prints-the-link-and-launches-nothing-when-not-a-terminal",
            "verbs/open-show-key-prints-the-key-and-still-launches-nothing",
        ],
        example: "sophia open",
    },
    Spec {
        path: &["logs"],
        summary: "The tail of the engine log for this home, keys masked",
        hosts: L,
        json: true,
        exit_codes: C01,
        proofs: &[
            "verbs/logs-tail-without-the-key",
        ],
        example: "sophia logs -n 20",
    },
    Spec {
        path: &["uninstall"],
        summary: "Remove what sophia wrote outside the home; --purge --yes also the home",
        hosts: L,
        json: true,
        exit_codes: C01,
        proofs: &["fresh/uninstall-leaves-only-the-home"],
        example: "sophia uninstall --json",
    },
    Spec {
        path: &["door", "add"],
        summary: "Name an address (a door) sophia can talk to",
        hosts: D,
        json: true,
        exit_codes: C01,
        proofs: &["door/cli-door-add-with-url"],
        example: "sophia door add work https://sophia.example.com",
    },
    Spec {
        path: &["door", "ls"],
        summary: "List the doors; local always exists",
        hosts: D,
        json: true,
        exit_codes: C01,
        proofs: &[
            "verbs/door-ls-shows-url-and-token-state-never-the-token",
            "verbs/door-ls-lists-local-as-default",
        ],
        example: "sophia door ls --json",
    },
    Spec {
        path: &["door", "use"],
        summary: "Make a door the default",
        hosts: D,
        json: true,
        exit_codes: C01,
        proofs: &[
            "verbs/door-use-unknown-name-exits-1-and-changes-nothing",
            "verbs/door-use-moves-the-default-marker",
        ],
        example: "sophia door use work",
    },
    Spec {
        path: &["door", "rm"],
        summary: "Remove a door and its stored token",
        hosts: D,
        json: true,
        exit_codes: C01,
        proofs: &[
            "verbs/door-rm-forgets-the-door-and-its-token",
        ],
        example: "sophia door rm work",
    },
    Spec {
        path: &["login"],
        summary: "Store a door's token, read from stdin or --token-file (never an argument)",
        hosts: D,
        json: true,
        exit_codes: C01,
        proofs: &["door/cli-door-login-from-stdin-stores-0600", "door/cli-door-login-refuses-a-token-argument"],
        example: "sophia login work < token.txt",
    },
    Spec {
        path: &["logout"],
        summary: "Forget a door's stored token",
        hosts: D,
        json: true,
        exit_codes: C01,
        proofs: &["door/cli-door-logout-then-graph-ls-fails-plainly"],
        example: "sophia logout work",
    },
    Spec {
        path: &["graph", "ls"],
        summary: "The graphs a door shows you",
        hosts: LD,
        json: true,
        exit_codes: C0134,
        proofs: &["door/cli-door-graph-ls-via-control-plane"],
        example: "sophia graph ls --door work --json",
    },
    Spec {
        path: &["graph", "info"],
        summary: "One graph: owner, role, state and (grammar doors) its address; the control plane's graph_info when the door offers it",
        hosts: LD,
        json: true,
        exit_codes: C0134,
        proofs: &[
            "verbs/graph-info-local-and-through-the-door",
        ],
        example: "sophia graph info notes --json",
    },
    Spec {
        path: &["graph", "new"],
        summary: "Create a graph through a door's control plane (exit 4 without graphs.write; exit 3 when the door offers no creation)",
        hosts: LD,
        json: true,
        exit_codes: C0134,
        proofs: &[
            "door/cli-door-graph-new-with-graphs-write-creates",
            "door/cli-door-graph-new-with-a-member-token-exits-4",
            "verbs/graph-info-local-and-through-the-door",
        ],
        example: "sophia graph new notes --title Notes --json",
    },
    Spec {
        path: &["graph", "backup"],
        summary: "Back up a local graph's whole folder to a .tar.gz with a manifest of file hashes (history, restore points, artifacts, folders, times all travel). A running engine copies it at one point in time (its backup_graph); a stopped one is read as it is; an engine too old for that must be stopped. Prints the sha256",
        hosts: L,
        json: true,
        exit_codes: C0134,
        proofs: &[
            "travel/backup-while-running-uses-the-engine-copy",
            "travel/backup-leaves-no-temporary-copy",
            "travel/backup-after-down-matches-its-printed-sha256",
            "travel/backup-archive-holds-no-lock-or-log-files",
            "travel/backup-through-a-door-exits-3",
        ],
        example: "sophia graph backup notes --out notes.tar.gz --json",
    },
    Spec {
        path: &["graph", "restore"],
        summary: "Restore a `graph backup` archive into the local home under its own id (hashes checked, atomic; an existing graph or a newer storage format is refused); the engine must be stopped. --as <new>: the engine copies it from a temporary folder to the new id, beside the graph it came from if that is here (restore points and creation time kept, and published Operations on engines from b6e11a4); an engine too old for that needs the archive's own id free",
        hosts: L,
        json: true,
        exit_codes: C0134,
        proofs: &[
            "travel/restore-into-another-home",
            "travel/restore-a-second-time-exits-1",
            "travel/restore-as-beside-the-live-graph-reads-the-older-copy",
            "travel/restore-as-beside-leaves-the-live-graph-files-unchanged",
            "travel/restore-as-from-folder-leaves-no-temporary-folder",
            "travel/restore-as-with-the-engine-running-leaves-it-running",
            "travel/restore-as-onto-a-taken-new-id-refuses",
            "travel/restore-as-keeps-every-note",
            "travel/restore-as-leaves-no-original-and-no-engine-running",
            "travel/restore-through-a-door-exits-3",
            "travel/restore-of-an-archive-with-one-changed-byte-exits-1-and-places-nothing",
            "travel/restore-of-a-newer-storage-format-exits-1-and-places-nothing",
            "travel/backup-keeps-documents-folder-and-place",
            "travel/backup-keeps-document-history",
            "travel/backup-keeps-the-restore-point",
            "travel/backup-keeps-the-artifact",
            "travel/backup-keeps-created-at-and-block-ids",
        ],
        example: "sophia graph restore notes.tar.gz --json",
    },
    Spec {
        path: &["graph", "export"],
        summary: "Write a graph to a file, with its sha256. v0: the engine's own export (an RDF dump), untouched; not the planned checkpoint archive",
        hosts: LD,
        json: true,
        exit_codes: C0134,
        proofs: &[
            "travel/cli-export-file-matches-printed-sha256",
            "travel/cli-export-leaves-source-unchanged",
            "travel/cli-interrupted-export-leaves-no-partial-file",
        ],
        example: "sophia graph export notes --out notes.trig --json",
    },
    Spec {
        path: &["graph", "import"],
        summary: "Create a graph from an export (rebuilt through the engine's tools) or an archive; refuses an existing graph. v0: no history, restore points or folders; not the planned checkpoint archive",
        hosts: LD,
        json: true,
        exit_codes: C0134,
        proofs: &[
            "travel/travel-block-ids-and-formatting-survive",
            "travel/cli-import-into-another-home-reproduces-the-graph",
            "travel/cli-import-onto-existing-graph-refused",
        ],
        example: "sophia graph import notes.tar.gz --as notes --json",
    },
    Spec {
        path: &["chat"],
        summary: "Chat through the vehicle client (vehicle room, or any vehicle verb), bound to the door and graph; exit 3 when vehicle is not installed",
        hosts: LD,
        json: true,
        exit_codes: C0134,
        proofs: &[
            "verbs/chat-without-vehicle-exits-3-with-one-line",
            "verbs/chat-dispatches-to-vehicle-bound-to-door-and-graph",
            "verbs/chat-on-the-owner-key-door-passes-the-home-not-the-key",
        ],
        example: "sophia chat sessions --json",
    },
    Spec {
        path: &["ride"],
        summary: "The JSONL ride for agents through vehicle ride, bound to the door and graph; exit 3 when vehicle is not installed",
        hosts: LD,
        json: true,
        exit_codes: C0134,
        proofs: &[
            "verbs/ride-without-vehicle-exits-3-with-one-line",
            "verbs/ride-dispatches-to-vehicle-ride-bound-to-door-and-graph",
        ],
        example: "sophia ride --new --client-id agent-7",
    },
    Spec {
        path: &["grapevine", "setup"],
        summary: "Turn local chat on: the chat server (its name is fixed forever at the first start), the chat graph, Sophia Compute (keeping run records only with a second consent: --keep-run-records or --no-run-records, or asked), then Grapevine only with your consent (--allow-grapevine, or asked) and, by a third consent, with agent sessions: a chat thread as one continuing conversation (--allow-agent-sessions or --no-agent-sessions, or asked); the model key is checked by name only, and what it shows comes from the chat server's own status. Exit 3 when the chat services are not installed; exit 2 asks for consent",
        hosts: L,
        json: true,
        exit_codes: C0134,
        proofs: &[
            "chat/grapevine-setup-asks-consent-before-anything",
            "chat/grapevine-setup-says-the-name-is-forever-before-the-first-start",
            "chat/grapevine-setup-answers-a-mention-in-the-thread",
            "chat/grapevine-setup-checks-the-model-key-by-name-only",
            "chat/grapevine-setup-never-prints-the-password",
            "chat/grapevine-setup-without-compute-says-the-reply",
            "chat/grapevine-under-a-long-home-path",
            "chat/grapevine-settings-on-disk-unchanged-by-the-service-calls",
            "chat/grapevine-setup-asks-run-records-consent-separately",
            "chat/grapevine-declining-withdraws-earlier-records-consent",
            "chat/grapevine-run-records-declined-reply-still-arrives",
            "chat/grapevine-run-records-kept-with-consent",
            "chat/grapevine-run-records-unavailable-on-engine-without-compute-grant",
            "chat/grapevine-reads-no-file-of-the-chat-server",
            "chat/grapevine-without-the-status-route-says-too-old",
            "chat/grapevine-not-installed-exits-3",
        ],
        example: "sophia grapevine setup --allow-grapevine --client-port 8010",
    },
    Spec {
        path: &["grapevine", "status"],
        summary: "The three chat services and the homeserver's version, the room, owner and address a Matrix app uses (from the chat server's own status: 127.0.0.1 only, federation off), whether replies are model-backed, how Grapevine replies now (each thread one conversation, or each mention on its own, as its health says) and whether agent sessions are allowed, and whether run records are kept. Exit 1 when this Grapevine is too old to say",
        hosts: L,
        json: true,
        exit_codes: C0134,
        proofs: &[
            "chat/grapevine-status-shows-services-room-and-reply",
            "chat/grapevine-status-shows-the-homeserver-version",
            "chat/grapevine-status-says-whether-run-records-are-kept",
            "chat/grapevine-reads-no-file-of-the-chat-server",
            "chat/grapevine-without-the-status-route-says-too-old",
            "chat/grapevine-not-installed-exits-3",
        ],
        example: "sophia grapevine status --json",
    },
    Spec {
        path: &["grapevine", "off"],
        summary: "Stop Grapevine (its grant withdrawn, agent sessions with it), Sophia Compute (its run records' consent withdrawn) and the chat server, and say what stays on disk",
        hosts: L,
        json: true,
        exit_codes: C0134,
        proofs: &[
            "chat/grapevine-off-stops-all-and-leaves-nothing-running",
            "chat/grapevine-settings-on-disk-unchanged-by-the-service-calls",
            "chat/grapevine-off-withdraws-run-records-consent",
            "chat/grapevine-not-installed-exits-3",
        ],
        example: "sophia grapevine off",
    },
    Spec {
        path: &["commands"],
        summary: "This list of verbs, as text or as the sophia.commands/1 JSON manifest",
        hosts: NONE,
        json: true,
        exit_codes: C01,
        proofs: &[
            "verbs/commands-text-names-every-manifest-verb",
        ],
        example: "sophia commands --json",
    },
    Spec {
        path: &["skill"],
        summary: "Write a SKILL.md for agents, generated from this list",
        hosts: NONE,
        json: true,
        exit_codes: C01,
        proofs: &[
            "verbs/skill-writes-skill-md-naming-every-verb",
        ],
        example: "sophia skill --out ./skills/sophia",
    },
];

/// The manifest as JSON.
pub fn manifest() -> Value {
    json!({
        "schema": SCHEMA,
        "version": env!("CARGO_PKG_VERSION"),
        "commands": COMMANDS.iter().map(|c| json!({
            "path": c.path,
            "summary": c.summary,
            "hosts": c.hosts,
            "json": c.json,
            "exitCodes": c.exit_codes,
            "proofs": c.proofs,
            "example": c.example,
        })).collect::<Vec<_>>(),
    })
}

/// A verb's help line: its summary, marked `(unproven)` when no check
/// exercises it.
pub fn help_line(c: &Spec) -> String {
    if c.proofs.is_empty() {
        format!("{} (unproven)", c.summary)
    } else {
        c.summary.to_string()
    }
}

/// Put the manifest's lines on clap's tree, so `--help` says what the
/// manifest says.
pub fn apply(mut cmd: clap::Command) -> clap::Command {
    for c in COMMANDS {
        cmd = set_about(cmd, c.path, help_line(c));
    }
    cmd
}

fn set_about(cmd: clap::Command, path: &[&str], about: String) -> clap::Command {
    match path.split_first() {
        None => cmd.about(about),
        Some((first, rest)) => {
            let rest: Vec<&str> = rest.to_vec();
            cmd.mut_subcommand(*first, move |sub| set_about(sub, &rest, about))
        }
    }
}

/// Every verb path clap accepts: each subcommand (not `help`) that has no
/// subcommands of its own, or whose subcommands are optional.
pub fn clap_verbs(cmd: &clap::Command) -> Vec<Vec<String>> {
    fn walk(cmd: &clap::Command, prefix: &mut Vec<String>, out: &mut Vec<Vec<String>>) {
        for sub in cmd.get_subcommands() {
            if sub.get_name() == "help" {
                continue;
            }
            prefix.push(sub.get_name().to_string());
            let has_subs = sub.get_subcommands().any(|s| s.get_name() != "help");
            if !has_subs || !sub.is_subcommand_required_set() {
                out.push(prefix.clone());
            }
            walk(sub, prefix, out);
            prefix.pop();
        }
    }
    let mut out = Vec::new();
    walk(cmd, &mut Vec::new(), &mut out);
    out
}

/// The SKILL.md for an agent that has never seen Sophia.
pub fn skill_md() -> String {
    let mut s = String::new();
    s.push_str(&format!(
        "---\nname: sophia\ndescription: Use the `sophia` command to run a person's Sophia (a knowledge-graph engine) and to read and write its graphs, on this machine or at any Sophia address (a door). Generated by sophia {} from its commands manifest.\n---\n\n",
        env!("CARGO_PKG_VERSION")
    ));
    s.push_str("# sophia\n\n");
    s.push_str("`sophia` runs a person's Sophia: one engine (`gardend`) per home directory, holding graphs of documents and RDF. Use it when a task needs that person's graphs, documents or notes, or to start, stop or check their Sophia.\n\n");
    s.push_str("## The daily loop\n\n");
    s.push_str("Pick the graph once (`sophia graph use notes`, or `--graph notes` on each call), then:\n\n");
    s.push_str("```sh\nsophia find \"heron\" --json                    # where is it? (document ids, matching text)\nsophia doc read d1                             # read it: markdown on stdout, nothing else\nsophia doc write d1 --title Notes < notes.md   # create or replace (stdin or --file)\necho \"one more line\" | sophia doc append d1   # add to the end\nsophia query 'SELECT ?d ?t WHERE { GRAPH ?g { ?d <http://purl.org/dc/terms/title> ?t } }'\nsophia doc read a | sophia doc write b         # copy a document\n```\n\n");
    s.push_str("- `find` is lexical; `--semantic` adds the semantic index when the embedding service has built one (the output says).\n- In SPARQL, wrap patterns in `GRAPH ?g { ... }`: the engine keeps a graph's data in named graphs.\n- No graph chosen: exit 2, and the message lists the graphs.\n- A viewer token reads; its writes exit 4.\n- A note that lost its text (the 0.1.4 engine's wipe): `sophia doctor --wiped` lists it with the snapshot and the exact `sophia doc restore ... --yes --revision <n>` command; `sophia doc history <id>` and `sophia doc read <id> --at <snapshot>` show what is there first.\n\n");
    s.push_str("## Rules\n\n");
    let no_json: Vec<String> = COMMANDS
        .iter()
        .filter(|c| !c.json)
        .map(|c| format!("`sophia {}`", c.path.join(" ")))
        .collect();
    s.push_str(&format!(
        "- Add `--json` to every verb (all take it except {}). Read stdout as one JSON object; on failure it is `{{\"ok\":false,\"exitCode\":n,\"error\":\"...\"}}`.\n",
        no_json.join(" and ")
    ));
    s.push_str("- Never put a token in an argument. Tokens come from `SOPHIA_TOKEN`, from `sophia login <door>` (which reads stdin or `--token-file`), or, for this machine, from the home itself.\n");
    s.push_str("- A door is an address. `local` means this machine's engine (started when needed). Choose one with `--door <name|url>`, else `SOPHIA_DOOR`, else `sophia door use`, else `local`.\n");
    s.push_str("- `sophia call --graph <g>` sends a tool call to one graph's own address; leave the graph out of the arguments then. A call that names another graph is refused (exit 4).\n");
    s.push_str("- Do not run `uninstall --purge --yes` unless the person asked: it deletes every graph.\n\n");
    s.push_str("## Exit codes\n\n");
    s.push_str("| code | meaning |\n|---|---|\n| 0 | done |\n| 1 | failed (read `error`) |\n| 2 | usage: a wrong verb or flag |\n| 3 | not offered by this door |\n| 4 | refused by a role or a binding: ask for a token with the right role, or use the right graph |\n\n");
    s.push_str("## Verbs\n\n");
    s.push_str("`hosts`: local = this machine's home; door = any Sophia address. Verbs marked (unproven) have no conformance check yet.\n\n");
    for c in COMMANDS {
        s.push_str(&format!(
            "- `sophia {}`: {}{}; e.g. `{}`\n",
            c.path.join(" "),
            help_line(c),
            if c.hosts.is_empty() {
                String::new()
            } else {
                format!(" [{}]", c.hosts.join(", "))
            },
            c.example
        ));
    }
    s.push_str("\n## A first session\n\n```sh\nsophia up --json                       # the engine, started or attached\nsophia graph ls --json                 # what graphs exist\nsophia graph new notes --title Notes --json\nsophia call write_document --graph notes '{\"document_id\":\"d1\",\"title\":\"D\",\"content\":\"hello\",\"format\":\"markdown\"}' --json\nsophia call read_document --graph notes '{\"document_id\":\"d1\",\"format\":\"markdown\"}' --json\n```\n\n");
    s.push_str("To give an MCP client the tools directly, run `sophia connect claude` (writes `./.mcp.json`) or use `sophia mcp` as a stdio server.\n");
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;
    use std::collections::BTreeSet;

    #[test]
    fn the_manifest_and_clap_name_the_same_verbs() {
        let clap: Vec<Vec<String>> = clap_verbs(&super::super::SophiaCli::command());
        let ours: Vec<Vec<String>> = COMMANDS
            .iter()
            .map(|c| c.path.iter().map(|s| s.to_string()).collect())
            .collect();
        let clap_set: BTreeSet<_> = clap.iter().cloned().collect();
        let our_set: BTreeSet<_> = ours.iter().cloned().collect();
        assert_eq!(
            our_set.len(),
            ours.len(),
            "a path appears twice in the manifest"
        );
        let missing: Vec<_> = clap_set.difference(&our_set).collect();
        let extra: Vec<_> = our_set.difference(&clap_set).collect();
        assert!(
            missing.is_empty(),
            "verbs clap accepts but the manifest lacks: {missing:?}"
        );
        assert!(
            extra.is_empty(),
            "verbs in the manifest clap does not accept: {extra:?}"
        );
        for must in [["mcp"], ["up"], ["down"], ["home"], ["uninstall"]] {
            assert!(our_set.contains(&vec![must[0].to_string()]), "{must:?}");
        }
    }

    #[test]
    fn help_comes_from_the_manifest() {
        // A verb's help ends with "(unproven)" exactly when its manifest
        // entry names no proof. Checked for every verb, so the test does
        // not depend on any one verb staying unproven.
        let mut cmd = apply(super::super::SophiaCli::command());
        for spec in COMMANDS {
            let mut at = &mut cmd;
            for part in spec.path {
                at = at
                    .find_subcommand_mut(part)
                    .unwrap_or_else(|| panic!("no subcommand {:?}", spec.path));
            }
            let about = at.get_about().map(|a| a.to_string()).unwrap_or_default();
            assert_eq!(
                about.ends_with("(unproven)"),
                spec.proofs.is_empty(),
                "{:?}: {about:?}",
                spec.path
            );
        }
    }

    /// Every proof id names a check that exists in conformance/: the check
    /// name appears as a literal in that suite's sources (or, for the
    /// resolver rows, as a case name).
    #[test]
    fn every_proof_names_a_real_check() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("conformance");
        if !root.is_dir() {
            return;
        }
        let read_dir = |d: &str| -> String {
            let mut all = String::new();
            for e in std::fs::read_dir(root.join(d)).unwrap().flatten() {
                if e.path()
                    .extension()
                    .is_some_and(|x| x == "mjs" || x == "json")
                {
                    all.push_str(&std::fs::read_to_string(e.path()).unwrap());
                }
            }
            all
        };
        for c in COMMANDS {
            for p in c.proofs {
                let (suite, check) = p.split_once('/').expect("suite/check");
                let dir = suite.split('[').next().unwrap();
                let src = read_dir(dir);
                let found = if let Some(case) = check.strip_prefix("resolver-client-") {
                    src.contains(&format!("\"name\": \"{case}\""))
                } else {
                    // A literal name, or a template `${x}-rest` whose
                    // prefix value appears in the suite as a string.
                    src.contains(&format!("'{check}'"))
                        || check.match_indices('-').any(|(i, _)| {
                            let (prefix, rest) = (&check[..i], &check[i..]);
                            src.contains(&format!("}}{rest}`"))
                                && src.contains(&format!("'{prefix}'"))
                        })
                };
                assert!(found, "{p}: no such check in conformance/{dir}");
            }
        }
    }

    /// HOME_PROOFS is every case of conformance/home/resolver-cases.json,
    /// no more and no fewer, plus the coverage row.
    #[test]
    fn home_proofs_match_the_resolver_cases() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("conformance/home/resolver-cases.json");
        let Ok(text) = std::fs::read_to_string(&path) else {
            return;
        };
        let v: Value = serde_json::from_str(&text).unwrap();
        let cases: BTreeSet<String> = v["cases"]
            .as_array()
            .unwrap()
            .iter()
            .map(|c| format!("home/resolver-client-{}", c["name"].as_str().unwrap()))
            .chain(["home/resolver-cases-cover-every-client-rule".to_string()])
            .collect();
        let ours: BTreeSet<String> = HOME_PROOFS.iter().map(|s| s.to_string()).collect();
        assert_eq!(ours.len(), HOME_PROOFS.len(), "a duplicate in HOME_PROOFS");
        let missing: Vec<_> = cases.difference(&ours).collect();
        let extra: Vec<_> = ours.difference(&cases).collect();
        assert!(missing.is_empty(), "cases HOME_PROOFS lacks: {missing:?}");
        assert!(extra.is_empty(), "HOME_PROOFS ids with no case: {extra:?}");
    }

    #[test]
    fn the_skill_is_short_and_names_every_verb() {
        let md = skill_md();
        assert!(md.lines().count() <= 150, "{} lines", md.lines().count());
        for c in COMMANDS {
            assert!(md.contains(&format!("`sophia {}`", c.path.join(" "))));
        }
        assert!(md.contains("Never put a token in an argument"));
    }
}
