#!/usr/bin/env python3
"""Compare LMA_TEX_LOG files (#166): tools/tex_compare.py ref.log run.log [run.log ...]
A texture (address, size, format) that decodes to exactly one content in the reference run is static
there; a run where it decodes to content the reference never had is a candidate for a read-back race
(a shirt back built from data that hadn't landed, or another team's). Prints those, per run."""
import sys, collections


def load(lines):
    """(address, size, format) -> [(generation, hash)] from a log's lines: `gen addr WxH fmt F hash`,
    then fields the log has gained since (swz, packed, d4, d5), ignored. Other lines are skipped."""
    d = collections.defaultdict(list)
    for l in lines:
        w = l.split()
        if len(w) < 6 or w[3] != 'fmt' or not w[0].isdigit():
            continue
        g, a, wh, _, fmt, h = w[:6]
        d[(a, wh, fmt)].append((int(g), h))
    return d


def static_of(ref):
    """The reference's textures with exactly one content: key -> hash."""
    return {k: v[0][1] for k, v in ref.items() if len({h for _, h in v}) == 1}


def differing(static, run):
    """[(key, other contents, first generation)] for the run's textures static in the reference but
    decoded to something else here, sorted."""
    bad = []
    for k, v in run.items():
        if k in static:
            others = sorted({h for _, h in v if h != static[k]})
            if others:
                bad.append((k, len(others), v[0][0]))
    return sorted(bad)


def main(argv):
    if len(argv) < 3:
        sys.exit(__doc__)
    with open(argv[1]) as f:
        static = static_of(load(f))
    bad_any = 0
    for p in argv[2:]:
        with open(p) as f:
            run = load(f)
        bad = differing(static, run)
        print(f"{p}: {len(run)} textures, {len(bad)} static in the reference but different here")
        for (a, wh, fmt), n, g in bad[:30]:
            print(f"   {a} {wh} fmt {fmt}: {n} other content(s)")
        bad_any += len(bad)
    return 1 if bad_any else 0


if __name__ == '__main__':
    sys.exit(main(sys.argv))
