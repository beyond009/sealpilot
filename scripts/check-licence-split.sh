#!/usr/bin/env bash
# Licence split guard (docs/licensing.md): the Apache-2.0 SDK side must not depend on the AGPL-3.0 core.
#   - Rust: no Apache-2.0 crate of the workspaces may reach an AGPL crate through normal or build
#     dependencies (all features on; dev-dependencies are tests and are not distributed with the crate).
#   - Web: the Apache-2.0 packages (web/packages/plugin-client, web/packages/ui) import nothing from web/src.
# Exit 1 on a violation. KNOWN lists the one reviewed exception, printed on every run until it is resolved.
set -euo pipefail
cd "$(dirname "$0")/.."

# sp-plugin's optional `inspect`/`wasm` features link sealpilot-wasm-host (core). See docs/licensing.md,
# "Open question: sealpilot-wasm-host".
KNOWN="sp-plugin->sealpilot-wasm-host"

fail=0
tmp=$(mktemp)
trap 'rm -f "$tmp"' EXIT
for manifest in Cargo.toml crates/plugin-guest/Cargo.toml plugins-examples/Cargo.toml; do
  cargo metadata --locked --all-features --format-version 1 --manifest-path "$manifest" >"$tmp" 2>/dev/null
  KNOWN="$KNOWN" python3 -I - "$tmp" <<'PY' || fail=1
import json, os, sys
d = json.load(open(sys.argv[1]))
pkgs = {p["id"]: p for p in d["packages"]}
nodes = {n["id"]: n for n in d["resolve"]["nodes"]}
known = set(os.environ["KNOWN"].split())
bad = 0
for m in d["workspace_members"]:
    root = pkgs[m]
    if (root.get("license") or "") != "Apache-2.0":
        continue
    seen, stack = set(), [(m, [root["name"]])]
    while stack:
        nid, path = stack.pop()
        for dep in nodes[nid]["deps"]:
            if all(k.get("kind") == "dev" for k in dep["dep_kinds"]):
                continue
            did = dep["pkg"]
            if did in seen:
                continue
            seen.add(did)
            p = pkgs[did]
            lic = p.get("license") or ""
            if "GPL" in lic and " OR " not in lic:
                edge = path[-1] + "->" + p["name"]
                tag = "KNOWN" if edge in known else "ERROR"
                print("%s: Apache-2.0 %s reaches %s %s via %s"
                      % (tag, root["name"], lic, p["name"], " -> ".join(path + [p["name"]])))
                bad += tag == "ERROR"
                continue
            stack.append((did, path + [p["name"]]))
sys.exit(1 if bad else 0)
PY
done

# An import that climbs two levels out of a package's src/ leaves the package (web/packages/<name>).
if grep -rnE "(from|import\(|require\(|@import)[[:space:]]*['\"](\.\./){2,}" web/packages/plugin-client/src web/packages/ui/src; then
  echo "ERROR: an Apache-2.0 web package imports from the AGPL web app (web/src)"
  fail=1
fi
if [ $fail != 0 ]; then
  echo "licence split: violations above"
  exit 1
fi
echo "licence split: ok"
