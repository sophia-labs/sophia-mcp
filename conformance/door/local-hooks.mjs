// Token hooks for a local engine, for `door/suite.mjs --hooks`:
//   CONFORMANCE_ENGINE=<gardend> CONFORMANCE_PROFILE=<profile dir> \
//     node conformance/door/suite.mjs ... --hooks conformance/door/local-hooks.mjs
// mint() issues a read-only token with `gardend token create`; revoke(id)
// revokes it with `gardend token revoke`. A hosted deployment supplies its own.
import { cleanEnv, run } from '../lib/proc.mjs';

const bin = process.env.CONFORMANCE_ENGINE;
const profile = process.env.CONFORMANCE_PROFILE;

export async function mint() {
  if (!bin || !profile) throw new Error('local-hooks needs CONFORMANCE_ENGINE and CONFORMANCE_PROFILE');
  const r = await run(bin, ['token', 'create', '--label', 'door-revoke-probe', '--grant', 'read-only', '--json', '--profile-dir', profile], { env: cleanEnv() });
  const j = JSON.parse(r.stdout);
  return { token: j.token, id: j.record.tokenId };
}

export async function revoke(id) {
  const r = await run(bin, ['token', 'revoke', id, '--profile-dir', profile], { env: cleanEnv() });
  if (r.code !== 0) throw new Error(`token revoke: exit ${r.code} ${r.stderr.trim().slice(0, 160)}`);
}
