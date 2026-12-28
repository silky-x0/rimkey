#!/usr/bin/env python3
"""Print the third-party notices for the Linux and Windows binaries.

Run in the project folder: python3 packaging/licences/notices.py > THIRD-PARTY-NOTICES.txt
Needs the crate sources (cargo fetch) and rust-docs, both of the toolchain that CI uses.
"""
import collections, html, json, pathlib, re, subprocess, sys

HERE = pathlib.Path(__file__).resolve().parent
TARGETS = {"x86_64-unknown-linux-gnu": "Linux", "x86_64-pc-windows-msvc": "Windows"}
# Crates that are published without the text of their licence.
MISSING = {
    r"iced_(core|debug|devtools|futures|graphics|program|renderer|runtime|widget|winit)": "iced",
    r"iced_(exdevtools|layershell)|layershellev|waycrate_xkbkeycode": HERE / "extra/waycrate-LICENSE",
    r"lyon_(geom|path)": HERE / "extra/lyon-LICENSE",
    r"clipboard-win": HERE / "extra/clipboard-win-LICENSE",
}
MARK = {
    "MIT": "Permission is hereby granted, free of charge",
    "Apache-2.0": "Apache License",
    "BSD-3-Clause": "Redistributions in binary form",
    "BSD-2-Clause": "Redistributions in binary form",
    "ISC": "Permission to use, copy, modify, and",
    "Zlib": "This software is provided",
    "BSL-1.0": "Boost Software License",
    "MPL-2.0": "Mozilla Public License",
    "Unicode-3.0": "UNICODE LICENSE V3",
}
# Of the crates inside the standard library, these can end in a Linux or Windows program.
STD = "cfg-if foldhash gimli hashbrown libc memchr rustc-demangle windows-link windows-sys".split()


def run(*command):
    return subprocess.run(command, check=True, capture_output=True, text=True).stdout


def read(path):
    return path.read_text(encoding="utf-8", errors="replace").replace("\r\n", "\n").lstrip("\ufeff").strip("\n")


def choose(expression):
    """The licences to follow: all that are joined by AND, else MIT where it is offered."""
    if " AND " in expression:
        return re.findall(r"[\w.-]+\d|MIT", expression)
    offered = [part.strip() for part in re.split(r" OR |/", expression)]
    return ["MIT"] if "MIT" in offered else offered[:1]


def licence_files(crate, folder, expression):
    names = [p for p in sorted(folder.iterdir()) if p.is_file() and re.search(r"licen[sc]e|copying|notice|copyright|^authors", p.name, re.I)]
    found = []
    for wanted in choose(expression):
        if wanted not in MARK:
            sys.exit(f"{crate}: unknown licence {wanted}")
        # Some copies of the Zlib licence break this line.
        having = [p for p in names if MARK[wanted].lower() in re.sub(r"\s+", " ", read(p)).lower()]
        if not having:
            other = next((v for k, v in MISSING.items() if re.fullmatch(k, crate)), None)
            if other is None:
                sys.exit(f"{crate}: no text for {wanted} in {[p.name for p in names]}")
            having = [folders["iced"] / "LICENSE" if other == "iced" else other]
        found += having
    return list(dict.fromkeys(found + [p for p in names if re.search(r"notice|copyright|^authors", p.name, re.I)]))


def header_notices(folder, known):
    """Copyright comments in source files that the licence files of the crate do not have."""
    for path in sorted((folder / "src").rglob("*.rs")):
        block = []
        for line in read(path).splitlines()[:150] + [""]:
            comment = re.match(r"\s*(?://[/!]?|/\*+|\*+/?)(.*)", line)
            if comment:
                block.append(re.sub(r"\s*\*+/\s*$", "", comment[1]))
                continue
            text = "\n".join(block).strip("\n")
            if "Sun Microsystems" in text and text.count("=====") > 1:
                # The rest of these comments explains the mathematics.
                text = text[text.index("====="):text.rindex("=====") + 5]
            lines = re.findall(r"(?:Copyright|©).*\d{4}.*|Copyright Sebastian.*", text)
            if lines and not all(l.strip() in known for l in lines):
                yield text if re.search("Redistribution|Permission|provided that", text) else lines
            block = []


sections = collections.defaultdict(list)


def add(name, text):
    text = "\n".join(l.rstrip() for l in text.strip("\n").splitlines())
    users = sections[re.sub(r"\s+", " ", text).strip().lower()]
    if not users:
        users.append(text)
    if name not in users:
        users.append(name)


metadata = json.loads(run("cargo", "metadata", "--locked", "--offline", "--format-version", "1"))
packages = {(p["name"], p["version"]): p for p in metadata["packages"]}
folders = {p["name"]: pathlib.Path(p["manifest_path"]).parent for p in metadata["packages"]}
root = pathlib.Path(metadata["workspace_root"])
own = {p["name"] for p in metadata["packages"] if p["id"] in metadata["workspace_members"]}

used = collections.defaultdict(list)
for target, system in TARGETS.items():
    tree = run("cargo", "tree", "--locked", "--offline", "-e", "normal,no-proc-macro", "--target", target, "--prefix", "none", "-f", "{p}")
    for name, version in sorted({tuple(l.split()[:2]) for l in tree.splitlines() if l}):
        if name not in own:
            used[name, version[1:]].append(system)

table = []
for (name, version), systems in sorted(used.items()):
    package = packages[name, version]
    folder = pathlib.Path(package["manifest_path"]).parent
    label = f"{name} {version}"
    if not package["license"]:
        sys.exit(f"{label}: no licence in its manifest")
    table.append(f"{label:<46}{package['license']:<56}{' and '.join(systems)}\n    {package['repository'] or 'https://crates.io/crates/' + name}")
    known = ""
    for path in licence_files(name, folder, package["license"]):
        known += read(path)
        add(label, read(path))
    credits = {}
    for notice in header_notices(folder, known):
        if isinstance(notice, str):
            add(f"{label} (in some of its files)", notice)
        else:
            credits.update(dict.fromkeys(line.strip() for line in notice))
    if credits:
        add(f"{label} (in some of its files)", "\n".join(sorted(credits)))
    for path in sorted(folder.rglob("*.xml")):
        for text in re.findall(r"(?s)<copyright>(.*?)</copyright>", read(path)):
            text = re.sub(r"^\s*<!\[CDATA\[|\]\]>\s*$", "", text)
            add(f"{name} {version} (Wayland protocol descriptions)", "\n".join(l.strip() for l in text.splitlines()))

source = lambda crate, path: read(folders[crate] / path)
add("iced_core (layout/flex.rs, from druid)", source("iced_core", "src/layout/DRUID_LICENSE"))
for crate, path in (("cursor-icon", "src/lib.rs"), ("winit", "src/keyboard.rs")):
    comments = re.findall(r"(?m)^//(?![/!]) ?(.*)", source(crate, path))
    first = next(i for i, line in enumerate(comments) if "This file contains" in line or "W3C" in line)
    last = max(i for i, line in enumerate(comments) if "END OF W3C SHORT NOTICE" in line)
    add(f"{crate} (names and descriptions from W3C documents)", "\n".join(comments[first:last]))
add("tracing-core (spin)", source("tracing-core", "src/spin/LICENSE"))
plasma = "plasma-wayland-protocols/LICENSES/"
add("wayland-protocols-plasma (blur.xml and other protocol descriptions)", source("wayland-protocols-plasma", plasma + "LGPL-2.1-or-later.txt"))
add("wayland-protocols-plasma (some protocol descriptions)", source("wayland-protocols-plasma", plasma + "MIT-CMU.txt"))
add("wayland-protocols-plasma (some protocol descriptions)", source("wayland-protocols-plasma", plasma + "BSD-3-Clause.txt"))

ofl = read(root / "assets/fonts/LICENSE.txt")
add("Fonts IBM Plex Sans and IBM Plex Mono", ofl)
cantarell = (folders["sctk-adwaita"] / "src/title/Cantarell-Regular.ttf").read_bytes()
if "Understanding Limited".encode("utf-16-be") not in cantarell:
    sys.exit("The Cantarell font of sctk-adwaita has changed: check its copyright")
add("Font Cantarell (in sctk-adwaita, Linux only)",
    "Copyright (c) 2009-2011, Understanding Limited (dave@understandinglimited.com),\n"
    "Copyright (c) 2010-2011, Jakub Steiner (jimmac@gmail.com).\n\n" + ofl[ofl.index("This Font Software is licensed"):])
add("Font Iced-Icons (in iced_graphics)", "Copyright (C) 2020 by original authors @ fontello.com")

docs = pathlib.Path(run("rustc", "--print", "sysroot").strip()) / "share/doc/rust"
page = read(docs / "COPYRIGHT-library.html")
plain = lambda text: html.unescape(re.sub(r"<[^>]+>", "", text))
start = page.index('id="in-tree-files"')
end = page.index('<h2 id="out-of-tree-dependencies"')
intree = re.sub(r"\n\s*\n+", "\n", plain("<" + page[start:end]))
rust = "The Rust standard library"
add(rust, "Files of the Rust standard library:\n" + "\n".join(l.strip() for l in intree.splitlines()[1:]))
for name in ("MIT", "Unicode-3.0", "Apache-2.0", "LLVM-exception", "BSD-2-Clause"):
    add(rust, read(docs / f"licenses/{name}.txt"))
for part in re.split(r"(?=<h3>)", page[end:])[1:]:
    title = plain(re.match(r"(?s)<h3>(.*?)</h3>", part)[1]).split()[-1]
    if re.sub(r"-\d.*", "", title) not in STD:
        continue
    for text in re.findall(r"(?s)<pre>(.*?)</pre>", part):
        if MARK["MIT"] in (text := plain(text)) or "copyright notice" in text[:400].lower() or MARK["Zlib"] in text:
            add(f"{title} (in the Rust standard library)", text)

rule = "=" * 80
print(f"""THIRD-PARTY NOTICES

Rimkey contains the software and fonts below. Each keeps its own licence. Where a
licence offers a choice, MIT was chosen if possible. The list comes first, then the texts.

The source code of every library is on https://crates.io under its name and
version. The source of option-ext, which is under the Mozilla Public License 2.0,
is at https://crates.io/crates/option-ext/{next(v for n, v in used if n == 'option-ext')}.

This software includes material copied from or derived from CSS Basic User
Interface Module Level 3, https://www.w3.org/TR/css-ui-3/.
Copyright (c) 2018 W3C (MIT, ERCIM, Keio, Beihang).

{rule}
LIBRARIES
{rule}
""")
print("\n".join(table))
print(f"""
{rule}
OTHER PARTS
{rule}

The Rust standard library                     Apache-2.0 OR MIT, and others below
Font IBM Plex Sans, IBM Plex Mono             OFL-1.1   https://github.com/IBM/plex
Font Cantarell (Linux only)                   OFL-1.1   in sctk-adwaita
Font Iced-Icons                               in iced_graphics
""")
for text, *names in sections.values():
    print(f"{rule}\nFOR: " + ",\n     ".join(names) + f"\n{rule}\n\n{text}\n")
