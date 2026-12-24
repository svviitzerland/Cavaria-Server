#!/usr/bin/env python3
"""Writes release notes from Conventional Commit subjects between two tags.

    python3 scripts/release-notes.py <new-tag> [previous-tag] > notes.md

Hand-written highlights in docs/releases/<new-tag>.md go on top.
Without a previous tag it takes the newest earlier tag (stable releases compare with the last
stable one, so a stable release lists everything since the last stable, alphas included).
"""
import re
import subprocess
import sys

GROUPS = [
    ("feat", "New"),
    ("fix", "Fixes"),
    ("perf", "Faster and lighter"),
    ("build", "Under the hood"),
    ("ci", "Under the hood"),
    ("refactor", "Under the hood"),
]
SKIP = {"docs", "test", "style", "chore"}
SUBJECT = re.compile(r"^(?P<type>[a-z]+)(?:\((?P<scope>[^)]*)\))?(?P<bang>!)?: (?P<text>.+)$")
VERSION = re.compile(r"^v(\d+)\.(\d+)\.(\d+)(?:-(alpha|beta)\.(\d+))?$")


def git(*args):
    return subprocess.run(["git", *args], check=True, capture_output=True, text=True).stdout


def key(tag):
    m = VERSION.match(tag)
    rank = {"alpha": 0, "beta": 1}.get(m[4], 2)
    return (int(m[1]), int(m[2]), int(m[3]), rank, int(m[5] or 0))


def previous(tag):
    """The newest earlier tag. A stable release compares with the last stable one."""
    stable = "-" not in tag
    older = [
        t
        for t in git("tag", "--list", "v*").split()
        if VERSION.match(t) and key(t) < key(tag) and not (stable and "-" in t)
    ]
    return max(older, key=key) if older else None


def main():
    if len(sys.argv) < 2:
        sys.exit(__doc__)
    tag = sys.argv[1]
    since = sys.argv[2] if len(sys.argv) > 2 else previous(tag)
    # Before the tag exists (the workflow writes notes first) the range ends at HEAD.
    end = tag if git("tag", "--list", tag).strip() else "HEAD"
    span = f"{since}..{end}" if since else end
    subjects = git("log", "--no-merges", "--format=%s", span).splitlines()

    groups = {}
    for s in subjects:
        m = SUBJECT.match(s.strip())
        if not m or m["type"] in SKIP:
            continue
        title = dict(GROUPS).get(m["type"])
        if not title:
            continue
        text = m["text"].strip().rstrip(".")
        text = text[0].upper() + text[1:]
        line = f"- {text}" + (f" ({m['scope']})" if m["scope"] else "")
        groups.setdefault(title, [])
        if line not in groups[title]:
            groups[title].append(line)

    changes = []
    for title in dict.fromkeys(t for _, t in GROUPS):
        if groups.get(title):
            changes.append(f"### {title}\n")
            changes.extend(groups[title])
            changes.append("")
    out = []
    # Hand-written highlights go on top when docs/releases/<tag>.md exists. Without a previous
    # tag (the first release) every commit so far is listed.
    try:
        with open(f"docs/releases/{tag}.md", encoding="utf-8") as f:
            out += [f.read().strip(), ""] + (["## Every change", ""] if changes else [])
    except FileNotFoundError:
        pass
    out += changes
    if not out:
        out = [f"The server for Cavaria {tag}. Nothing else changed in it.", ""]
    if since:
        repo = git("config", "--get", "remote.origin.url").strip()
        m = re.search(r"github\.com[:/](.+?)(?:\.git)?$", repo)
        if m:
            out.append(f"**Compare:** https://github.com/{m[1]}/compare/{since}...{tag}")
    print("\n".join(out).rstrip() + "\n")


if __name__ == "__main__":
    main()
