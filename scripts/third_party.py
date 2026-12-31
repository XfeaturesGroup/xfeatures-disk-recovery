#!/usr/bin/env python3
"""Writes THIRD-PARTY.txt: licenses of everything built into the program.

Usage: scripts/third_party.py   (after `npm ci` in web/)
"""
import json
import pathlib
import subprocess

ROOT = pathlib.Path(__file__).resolve().parent.parent
TARGETS = ["x86_64-pc-windows-msvc", "x86_64-unknown-linux-musl"]
# What the web interface is made of; "scheduler" comes with react-dom.
NPM = [*json.loads((ROOT / "web/package.json").read_text(encoding="utf-8"))["dependencies"], "scheduler"]

# Packages that came without the text of their license, and the loader of
# WebView2 by Microsoft that one of them brings along.
SAVED = ROOT / "scripts/licenses"
WINDOW = ["webview2-com", "webview2-com-sys", "webview2-com-macros"]


def texts(folder):
    names = ("license", "licence", "copying", "notice", "unlicense", "copyright")
    files = [f for f in sorted(folder.iterdir()) if f.is_file() and f.name.lower().startswith(names)]
    return [f.read_text(encoding="utf-8", errors="replace").replace("\r\n", "\n").strip() for f in files]


def crates():
    found = {}
    for t in TARGETS:
        out = subprocess.run(["cargo", "metadata", "--format-version", "1", "--locked", "--filter-platform", t], cwd=ROOT, capture_output=True, check=True).stdout
        meta = json.loads(out)
        packages = {p["id"]: p for p in meta["packages"]}
        nodes = {n["id"]: n for n in meta["resolve"]["nodes"]}
        queue = [i for i in meta["workspace_members"]]
        seen = set(queue)
        while queue:
            for d in nodes[queue.pop()]["deps"]:
                # Only what ends up in the program: no tests, no build scripts.
                if any(k["kind"] is None for k in d["dep_kinds"]) and d["pkg"] not in seen:
                    seen.add(d["pkg"])
                    queue.append(d["pkg"])
        for i in seen - set(meta["workspace_members"]):
            p = packages[i]
            found[(p["name"], p["version"])] = (p["license"] or "see below", pathlib.Path(p["manifest_path"]).parent)
    return found


def main():
    items = [(n, v, lic, texts(d)) for (n, v), (lic, d) in crates().items()]
    for n in NPM:
        d = ROOT / "web/node_modules" / n
        if not d.exists():
            print("not installed, skipped:", n)
            continue
        p = json.loads((d / "package.json").read_text(encoding="utf-8"))
        items.append((n, p["version"], p.get("license", "see below"), texts(d)))
    saved = lambda n: (SAVED / f"{n}.txt").read_text(encoding="utf-8").strip()
    items = [(n, v, lic, ts or ([saved(WINDOW[0])] if n in WINDOW else [])) for n, v, lic, ts in items]
    items.append(("WebView2 Loader", "(Windows only)", "BSD-3-Clause", [saved("webview2-loader")]))
    items.sort(key=lambda i: (i[0].lower(), i[1]))
    out = ["Xfeatures Disk Recovery includes these libraries and fonts.\n"]
    out += [f"  {n} {v} - {lic}" for n, v, lic, _ in items]
    used = {}
    for n, v, _, ts in items:
        for t in ts:
            # The same text is often wrapped differently.
            used.setdefault(" ".join(t.split()), (t, []))[1].append(f"{n} {v}")
    for t, who in used.values():
        out += ["", "=" * 78, ", ".join(who), "=" * 78, "", t]
    (ROOT / "THIRD-PARTY.txt").write_text("\n".join(out) + "\n", encoding="utf-8", newline="\n")
    print(len(items), "packages;", "without a license file:", [f"{n} ({lic})" for n, _, lic, ts in items if not ts])


main()
