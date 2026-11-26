#!/usr/bin/env python3
"""Extract the kernel's wasm import declarations from kernel/patches/linux/*.patch.

Pass 1: collect every import NAME declared through __unkernel_import(...) /
        __wasi_import(...) (single- or multi-line) plus raw .import_module asm,
        together with the module it belongs to.
Pass 2: find the extern prototype carrying that name (possibly a different hunk
        of the same patch, or a later patch that declares it).

Emits: | module | import name | C prototype | provenance |
"""
import glob
import os
import re

patches = sorted(glob.glob("kernel/patches/linux/*.patch"))
text = {}
for p in patches:
    text[os.path.basename(p)] = open(p, encoding="utf-8", errors="replace").read().splitlines()

# ---- pass 1: names + module -------------------------------------------------
names = {}
WASI_NAME = re.compile(r"^\+.*__wasi_import\(\s*(\w+)\s*\)")
UNK_NAME = re.compile(r"^\+.*__unkernel_import\(\s*(\w+)\s*\)")
UNK_OPEN = re.compile(r"^\+.*__unkernel_import\(\s*$")
ASM_IMP = re.compile(r"^\+\.import_module\s+(\w+)\s*,\s*(\w+)")
for base, lines in text.items():
    for i, line in enumerate(lines):
        m = WASI_NAME.search(line)
        if m:
            names.setdefault(m.group(1), ("wasi_snapshot_preview1", f"{base}:{i + 1}"))
        m = UNK_NAME.search(line)
        if m:
            names.setdefault(m.group(1), ("unkernel", f"{base}:{i + 1}"))
        if UNK_OPEN.search(line) and i + 1 < len(lines):
            nxt = lines[i + 1].lstrip("+ \t").rstrip(");")
            if re.fullmatch(r"\w+", nxt):
                names.setdefault(nxt, ("unkernel", f"{base}:{i + 1}"))
        m = ASM_IMP.search(line)
        if m:
            names.setdefault(m.group(1), (m.group(2), f"{base}:{i + 1}"))

# ---- pass 2: prototypes -----------------------------------------------------
def find_proto(name):
    pat = re.compile(r"^\+.*?\b(?:extern\s+)?([A-Za-z_][A-Za-z0-9_ ]*?)\s+(?:wasi_)?"
                     + re.escape(name) + r"\s*\(([^;]*?)\)\s*(?:__\w+_import|;|$)")
    asm = re.compile(r"^\+\.functype\s+" + re.escape(name) + r"\(([^)]*)\)\s*->\s*\(([^)]*)\)")
    for base, lines in text.items():
        for i, line in enumerate(lines):
            if name not in line:
                continue
            joined = line
            for k in range(i + 1, min(len(lines), i + 8)):
                if joined.count("(") > joined.count(")"):
                    joined = joined + " " + lines[k].lstrip("+").strip()
                else:
                    break
            m = pat.match(joined)
            if m:
                ret = " ".join(m.group(1).split())
                args = " ".join(m.group(2).split())
                fn = ("wasi_" + name) if ("wasi_" + name + "(") in joined.replace(" ", "") or ("wasi_" + name) in joined else name
                if args == "":
                    args = "void"
                return f"{ret} {fn}({args})", f"{base}:{i + 1}"
            a = asm.match(line)
            if a:
                return f"{a.group(2).strip()} {name}({a.group(1).strip()})", f"{base}:{i + 1}"
    return f"<undeclared> {name}(?)", "?"

js = {}
for p in glob.glob("js/**/*.ts", recursive=True):
    js[p] = open(p, encoding="utf-8", errors="replace").read()

def js_refs(name):
    hits = [p for p, src in js.items() if re.search(r"\b" + re.escape(name) + r"\s*[(:]", src)]
    return hits

rows = []
for name, (mod, where) in sorted(names.items(), key=lambda kv: (kv[1][0], kv[0])):
    proto, pwhere = find_proto(name)
    if name == "name":
        continue
    hits = js_refs(name)
    where_js = ", ".join("`" + h + "`" for h in hits[:3]) if hits else "**no host reference**"
    rows.append(f"| `{mod}` | `{name}` | `{proto}` | `{pwhere}` | {len(hits)} | {where_js} |")

print(f"<!-- {len(rows)} imports -->")
print("\n".join(rows))
