#!/usr/bin/env python3
"""Generate .kiro/agents/<role>.json (the Kiro Crew agent specs) from
.github/agents.json and the prompts in .kiro/agents/prompts/.

    python3 tools/agents/generate_agents.py                  # rewrite the repo copies
    python3 tools/agents/generate_agents.py --check          # CI: fail when stale
    python3 tools/agents/generate_agents.py --install-global # copy into ~/.kiro/agents
    python3 tools/agents/generate_agents.py --check-global   # fail when ~/.kiro/agents is stale

The prompt is inlined (role prompt + common.md), because some Crew harnesses
(Codex, OpenCode) do not read `file://` resources from a spec. The Task Runner
plans outside the repo, so it only finds agents in ~/.kiro/agents. Crew seals
that folder read-only inside its sandbox (crons included), so only the operator
can run --install-global; the dispatcher runs --check-global every tick and
says when the copy is stale.

The `permissions` rules apply where Crew's gate sees each tool call (OpenCode,
kiro-cli/KAS); Codex runs most calls itself and ignores them. See
docs/agent-loop.md.
"""
from __future__ import annotations

import json
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
PROMPTS = ROOT / ".kiro" / "agents" / "prompts"

DESCRIPTIONS = {
    "backend-dev": "oxidize backend engineer: Rust (axum handlers, models, storage, Firefly III client) and its tests.",
    "frontend-dev": "oxidize frontend engineer: static/ HTML, CSS and JS (Chart.js dashboards) and their vitest tests.",
    "spec-author": "oxidize spec writer: turns a feature request into requirements.md, design.md and tasks.md under .kiro/specs/.",
    "qa": "oxidize independent reviewer: checks a PR against its ticket and CLAUDE.md, writes .qa/verdict.json.",
}
OWNER_ONLY = [".kiro/**", ".github/**", "tools/**", "scripts/check.sh", "CLAUDE.md", "AGENTS.md"]
COMMON_SHELL = [
    "cargo *", "npm *", "npx *", "node *",
    "git status*", "git diff*", "git log*", "git show*", "git add *", "git commit *",
    "git merge*", "git rev-parse*", "git ls-files*", "ls*", "mkdir *", "pwd",
]
DENY_SHELL = [
    "git push*", "git remote*", "git config*", "git reset*", "git checkout main*",
    "gh *", "sudo *", "kubectl *", "env", "printenv*", "*github.com*", "*api.github*",
    "cd *", "*&& cd *", "*; cd *", "pushd *", "*--prefix*", "npm -g*", "npm * -g*",
    "npm *--global*", "cargo install*", "*~/*", "*$HOME*", "*/home/*",
]
HOOK_TIMEOUT_MS = 60000


def scope_check_stop(role: str) -> dict:
    return {"command": f"python3 tools/hooks/scope-check.py --role {role}", "timeout_ms": HOOK_TIMEOUT_MS}


def prompt_text(role: str) -> str:
    return (PROMPTS / f"{role}.md").read_text().rstrip() + "\n\n" + (PROMPTS / "common.md").read_text()


def build(role: str, ownership: dict) -> dict:
    if role == "qa":
        write = [".qa/**"]
        shell = [s for s in COMMON_SHELL if not s.startswith(("git add", "git commit"))]
        shell += ["git add .qa*", "git commit *", "git fetch origin*", "git merge-base*"]
        hooks: dict = {}
    else:
        write = sorted(set(ownership["roles"][role] + ownership["shared"]))
        shell = list(COMMON_SHELL)
        hooks = {"stop": [scope_check_stop(role)]}
    # A deny rule beats an allow rule, so a role that agents.json gives a path
    # under an owner-only folder (spec-author: .kiro/specs/**) is denied the rest
    # of that folder by name instead of the whole folder.
    deny = OWNER_ONLY
    if role == "spec-author":
        deny = [p for p in OWNER_ONLY if p != ".kiro/**"] + [".kiro/agents/**"]
    return {
        "name": role,
        "description": DESCRIPTIONS[role],
        "prompt": prompt_text(role),
        "tools": ["fs_read", "fs_write", "execute_bash", "grep", "glob"],
        "allowedTools": ["fs_read", "grep", "glob"],
        "hooks": hooks,
        "permissions": {"rules": [
            {"capability": "fs_read", "effect": "allow"},
            {"capability": "fs_write", "match": write, "effect": "allow"},
            {"capability": "fs_write", "match": deny, "effect": "deny"},
            {"capability": "shell", "match": shell, "effect": "allow"},
            {"capability": "shell", "match": DENY_SHELL, "effect": "deny"},
        ]},
    }


def render(role: str, ownership: dict) -> str:
    return json.dumps(build(role, ownership), indent=2) + "\n"


def main(argv: list[str]) -> int:
    ownership = json.loads((ROOT / ".github" / "agents.json").read_text())
    roles = [*ownership["roles"], "qa"]
    missing = [r for r in roles if r not in DESCRIPTIONS]
    if missing:
        print(f"No description for role(s) {missing}; add them to DESCRIPTIONS.")
        return 1
    if "--check-global" in argv:
        home = Path.home() / ".kiro" / "agents"
        stale = [r for r in roles
                 if not (home / f"{r}.json").is_file() or (home / f"{r}.json").read_text() != render(r, ownership)]
        if stale:
            print(f"stale or missing in {home}: {', '.join(stale)}")
            return 1
        return 0
    if "--install-global" in argv:
        home = Path.home() / ".kiro" / "agents"
        home.mkdir(parents=True, exist_ok=True)
        for role in roles:
            (home / f"{role}.json").write_text(render(role, ownership))
            print(f"installed {home / f'{role}.json'}")
        return 0
    stale = []
    for role in roles:
        path = ROOT / ".kiro" / "agents" / f"{role}.json"
        text = render(role, ownership)
        if "--check" in argv:
            if not path.exists() or path.read_text() != text:
                stale.append(str(path.relative_to(ROOT)))
        else:
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(text)
    if stale:
        print("Agent files out of date; run python3 tools/agents/generate_agents.py:", *stale, sep="\n  ")
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
