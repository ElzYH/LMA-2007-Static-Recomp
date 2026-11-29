#!/usr/bin/env python3
"""Name the game's functions from its own strings (#1141, step 1 of the native game).

  tools/fn_names.py [--export DIR] [--out FILE] [--summary]

The game names itself: its error messages say which function they are in
("GP: Error in World_TerritoryNumRelegatedTeamsGet - ...") and its assertions carry the source file
("C:\\...\\MainGame\\Database\\World.cpp"). From the Ghidra export (functions.tsv, strings.tsv,
xrefs.tsv, calls.tsv; local, never in the repo) this writes one line per function it can place:

  address  name  module  how

  name    the function's own name, from an error message that only this function uses, else empty
  module  the source file (path below GameSource\\, no .cpp), from the function's own strings, or
          "~"-prefixed when only inferred: every caller that has a module has this one
  how     "msg" (named by its message), "msg-shared" (the same name is in 2+ functions: one is
          probably inlined into the other), "file" (module from its own strings), "callers"

The output is derived from the player's disc, so it stays local like the export (default
~/lma/refs/ghidra/export/names.tsv). Tests: tools/test_fn_names.py
"""
import argparse
import bisect
import collections
import os
import re
import sys

MSG = re.compile(r"(?:Error in|ERROR in|Error:|Warning in|WARNING in)\s*([A-Z][A-Za-z0-9]*_[A-Za-z0-9_]+)")
SRC = re.compile(r"GameSource[\\/](.+?)\.cpp", re.I)


def hexint(s):
    try:
        return int(s, 16)
    except ValueError:
        return None


def rows(path):
    with open(path, encoding="utf-8", errors="replace") as f:
        next(f, None)
        for line in f:
            yield line.rstrip("\n").split("\t")


def load(d):
    funcs = []
    for p in rows(os.path.join(d, "functions.tsv")):
        a = hexint(p[0]) if p else None
        if a is not None and len(p) >= 3:
            funcs.append((a, int(p[2] or 0)))
    funcs.sort()
    strings = {}
    for p in rows(os.path.join(d, "strings.tsv")):
        a = hexint(p[0]) if p else None
        if a is not None and len(p) >= 3:
            strings[a] = "\t".join(p[2:])
    starts = [a for a, _ in funcs]

    def owner(x):
        i = bisect.bisect_right(starts, x) - 1
        if i >= 0 and x < starts[i] + max(funcs[i][1], 1):
            return starts[i]
        return None

    used = collections.defaultdict(list)
    for p in rows(os.path.join(d, "xrefs.tsv")):
        if len(p) < 2:
            continue
        f, t = hexint(p[0]), hexint(p[1])
        if f is None or t not in strings:
            continue
        o = owner(f)
        if o is not None:
            used[o].append(strings[t])
    callers = collections.defaultdict(set)
    cp = os.path.join(d, "calls.tsv")
    if os.path.exists(cp):
        for p in rows(cp):
            if len(p) >= 2:
                a, b = hexint(p[0]), hexint(p[1])
                if a is not None and b is not None:
                    callers[b].add(a)
    return starts, used, callers


def module_of(path):
    return path.replace("\\", "/")


def derive(starts, used, callers):
    names, modules, how = {}, {}, {}
    claims = collections.defaultdict(set)
    for f, ss in used.items():
        c = collections.Counter(m for s in ss for m in MSG.findall(s))
        if c:
            top = c.most_common(1)[0][0]
            claims[top].add(f)
        files = collections.Counter(module_of(m) for s in ss for m in SRC.findall(s))
        if files:
            modules[f] = files.most_common(1)[0][0]
            how[f] = "file"
    for name, fs in claims.items():
        for f in fs:
            names[f] = name
            how[f] = "msg" if len(fs) == 1 else "msg-shared"
    # one pass of inference: a function with no module of its own, whose callers with a module all
    # agree, belongs there (a static helper of that file)
    inferred = {}
    for f in starts:
        if f in modules:
            continue
        ms = {modules[c] for c in callers.get(f, ()) if c in modules}
        if len(ms) == 1:
            inferred[f] = "~" + ms.pop()
            how.setdefault(f, "callers")
    modules.update(inferred)
    return names, modules, how


def main(argv):
    ap = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    ap.add_argument("--export", default=os.path.expanduser("~/lma/refs/ghidra/export"))
    ap.add_argument("--out", help="default: <export>/names.tsv")
    ap.add_argument("--summary", action="store_true", help="print counts only")
    a = ap.parse_args(argv)
    starts, used, callers = load(a.export)
    names, modules, how = derive(starts, used, callers)
    out = a.out or os.path.join(a.export, "names.tsv")
    placed = sorted(set(names) | set(modules))
    if not a.summary:
        with open(out, "w") as f:
            f.write("address\tname\tmodule\thow\n")
            for x in placed:
                f.write(f"{x:08x}\t{names.get(x, '')}\t{modules.get(x, '')}\t{how.get(x, '')}\n")
    c = collections.Counter(how[x] for x in placed)
    own = sum(1 for x in placed if not modules.get(x, "~").startswith("~"))
    print(f"{len(starts)} functions: {len(names)} named ({c['msg']} unique, {c['msg-shared']} shared), "
          f"{own} with their own module, {c['callers']} more by their callers, "
          f"{len({m.lstrip('~') for m in modules.values()})} modules" + ("" if a.summary else f" -> {out}"))
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
