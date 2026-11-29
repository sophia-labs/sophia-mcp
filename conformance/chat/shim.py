"""Run Grapevine's own local chat end to end (scripts/local_chat_run.py, its run()) and print what it saw.

    python shim.py --grapevine <checkout> --gardend <engine> --tuwunel <homeserver> [--compute <dir>] [--agent-model <id>]

The run is Grapevine's, unchanged: this only loads the script from the checkout, calls run() the way the
checkout's own tests do, and prints one line ``SEEN <json>`` (or ``FAILED <json>``) for the conformance suite.
Its step lines go to stderr. The workdir is a short folder under /tmp (Grapevine puts a Unix socket in it).
"""
import argparse
import importlib.util
import json
import shutil
import sys
import tempfile
from pathlib import Path


def main() -> int:
    p = argparse.ArgumentParser()
    p.add_argument("--grapevine", type=Path, required=True)
    p.add_argument("--gardend", type=Path, required=True)
    p.add_argument("--tuwunel", type=Path, required=True)
    p.add_argument("--compute", type=Path)
    p.add_argument("--agent-model")
    a = p.parse_args()
    spec = importlib.util.spec_from_file_location("local_chat_run", a.grapevine / "scripts" / "local_chat_run.py")
    script = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(script)
    workdir = Path(tempfile.mkdtemp(prefix="gv-proof-", dir="/tmp"))
    lines: list[str] = []
    try:
        seen = script.run(a.gardend, a.tuwunel, workdir, say=lines.append, compute=a.compute, agent_model=a.agent_model)
        seen["workdir"] = str(workdir)
        print("SEEN " + json.dumps(seen, default=str))
        return 0
    except Exception as error:  # the run raises RunError on the first thing that fails
        print("FAILED " + json.dumps({"error": repr(error), "refused": getattr(error, "refused", None)}))
        return 1
    finally:
        sys.stderr.write("\n".join(lines) + "\n")
        shutil.rmtree(workdir, ignore_errors=True)


if __name__ == "__main__":
    sys.exit(main())
