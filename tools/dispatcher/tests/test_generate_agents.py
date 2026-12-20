import importlib.util
import json
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

ROOT = Path(__file__).resolve().parents[3]
sys.dont_write_bytecode = True
sys.path.insert(0, str(ROOT / "tools" / "dispatcher"))

import pr_policy  # noqa: E402

_spec = importlib.util.spec_from_file_location("generate_agents", ROOT / "tools" / "agents" / "generate_agents.py")
ga = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(ga)

OWNERSHIP = json.loads((ROOT / ".github/agents.json").read_text())
ROLES = [*OWNERSHIP["roles"], "qa"]
PROMPTS = ROOT / ".kiro" / "agents" / "prompts"
SCRIPT = ROOT / "tools" / "agents" / "generate_agents.py"


def rules(spec, capability, effect):
    return [r for r in spec["permissions"]["rules"] if r["capability"] == capability and r["effect"] == effect]


class Check(unittest.TestCase):
    def test_check_passes_on_committed_files(self):
        r = subprocess.run([sys.executable, str(SCRIPT), "--check"], capture_output=True, text=True,
                           env={"PATH": "/usr/bin:/bin:/usr/local/bin", "PYTHONDONTWRITEBYTECODE": "1"})
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        self.assertEqual(r.stdout, "")

    def test_committed_files_equal_the_rendered_specs(self):
        for role in ROLES:
            self.assertEqual((ROOT / ".kiro" / "agents" / f"{role}.json").read_text(),
                             ga.render(role, OWNERSHIP), role)

    def test_check_reports_a_stale_file_without_writing(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / ".github").mkdir()
            (root / ".github" / "agents.json").write_text(json.dumps(OWNERSHIP))
            agents = root / ".kiro" / "agents"
            agents.mkdir(parents=True)
            for role in ROLES:
                (agents / f"{role}.json").write_text(ga.render(role, OWNERSHIP))
            (agents / "backend-dev.json").write_text("{}\n")
            with mock.patch.object(ga, "ROOT", root), mock.patch("builtins.print") as out:
                self.assertEqual(ga.main(["--check"]), 1)
            self.assertIn(".kiro/agents/backend-dev.json", " ".join(str(a) for c in out.call_args_list
                                                                     for a in c.args))
            self.assertEqual((agents / "backend-dev.json").read_text(), "{}\n")

    def test_role_without_description_fails(self):
        extra = {**OWNERSHIP, "roles": {**OWNERSHIP["roles"], "ghost-dev": ["ghost/**"]}}
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / ".github").mkdir()
            (root / ".github" / "agents.json").write_text(json.dumps(extra))
            with mock.patch.object(ga, "ROOT", root), mock.patch("builtins.print"):
                self.assertEqual(ga.main(["--check"]), 1)
            self.assertFalse((root / ".kiro").exists())


class Specs(unittest.TestCase):
    def test_every_role_and_qa_has_a_spec(self):
        self.assertEqual(set(OWNERSHIP["roles"]), {"backend-dev", "frontend-dev", "spec-author"})
        for role in ROLES:
            path = ROOT / ".kiro" / "agents" / f"{role}.json"
            self.assertTrue(path.is_file(), role)
            spec = json.loads(path.read_text())
            self.assertEqual(spec["name"], role)
            self.assertEqual(spec["description"], ga.DESCRIPTIONS[role])

    def test_dev_roles_have_a_scope_check_stop_hook(self):
        for role in OWNERSHIP["roles"]:
            spec = ga.build(role, OWNERSHIP)
            self.assertEqual(list(spec["hooks"]), ["stop"], role)
            cmds = [h["command"] for h in spec["hooks"]["stop"]]
            self.assertEqual(cmds, [f"python3 tools/hooks/scope-check.py --role {role}"])
            self.assertTrue((ROOT / "tools" / "hooks" / "scope-check.py").is_file())

    def test_qa_has_no_hooks(self):
        self.assertEqual(ga.build("qa", OWNERSHIP)["hooks"], {})

    def test_prompt_has_role_prompt_and_common_rules(self):
        common = (PROMPTS / "common.md").read_text()
        for role in ROLES:
            prompt = ga.build(role, OWNERSHIP)["prompt"]
            own = (PROMPTS / f"{role}.md").read_text().rstrip()
            self.assertTrue(prompt.startswith(own), role)
            self.assertIn(common, prompt, role)
            self.assertTrue(prompt.endswith(common), role)

    def test_fs_write_allow_is_role_paths_plus_shared(self):
        for role in OWNERSHIP["roles"]:
            allow = rules(ga.build(role, OWNERSHIP), "fs_write", "allow")
            self.assertEqual(len(allow), 1, role)
            self.assertEqual(sorted(allow[0]["match"]),
                             sorted(set(OWNERSHIP["roles"][role] + OWNERSHIP["shared"])), role)

    def test_qa_may_write_only_its_verdict(self):
        allow = rules(ga.build("qa", OWNERSHIP), "fs_write", "allow")
        self.assertEqual([r["match"] for r in allow], [[".qa/**"]])

    def test_owner_only_paths_are_denied_to_every_role(self):
        for role in ROLES:
            deny = rules(ga.build(role, OWNERSHIP), "fs_write", "deny")
            self.assertEqual(len(deny), 1, role)
            if role == "spec-author":
                continue
            self.assertEqual(deny[0]["match"], ga.OWNER_ONLY, role)
        for path in (".kiro/**", ".github/**", "tools/**", "scripts/check.sh", "CLAUDE.md", "AGENTS.md"):
            self.assertIn(path, ga.OWNER_ONLY)

    def test_spec_author_may_write_specs_and_nothing_else_under_kiro(self):
        spec = ga.build("spec-author", OWNERSHIP)
        self.assertEqual(rules(spec, "fs_write", "allow")[0]["match"],
                         sorted({".kiro/specs/**", *OWNERSHIP["shared"]}))
        deny = rules(spec, "fs_write", "deny")[0]["match"]
        self.assertNotIn(".kiro/**", deny)
        for path in (".kiro/agents/**", ".github/**", "tools/**", "scripts/check.sh", "CLAUDE.md", "AGENTS.md"):
            self.assertIn(path, deny)
        files = lambda *names: [{"filename": n, "additions": 1, "deletions": 0} for n in names]  # noqa: E731
        self.assertEqual(pr_policy.check_files("spec-author", files(".kiro/specs/05-x/tasks.md"), OWNERSHIP), [])
        for path in (".kiro/agents/qa.json", ".github/agents.json", "src/main.rs"):
            self.assertTrue(pr_policy.check_files("spec-author", files(path), OWNERSHIP), path)
        self.assertIn("owner-only", pr_policy.check_files("backend-dev", files(".kiro/specs/05-x/tasks.md"), OWNERSHIP)[0])

    def test_no_owned_path_is_owner_only(self):
        for role, paths in OWNERSHIP["roles"].items():
            if role == "spec-author":
                continue  # given .kiro/specs/** by name; see the test above
            for p in paths + OWNERSHIP["shared"]:
                self.assertNotIn(p, ga.OWNER_ONLY, (role, p))
                self.assertFalse(pr_policy.matches(p.replace("**", "x").replace("*", "x"), pr_policy.OWNER_ONLY),
                                 (role, p))

    def test_shell_denies_push_and_github(self):
        for role in ROLES:
            spec = ga.build(role, OWNERSHIP)
            deny = rules(spec, "shell", "deny")[0]["match"]
            for cmd in ("git push*", "gh *", "*api.github*"):
                self.assertIn(cmd, deny, role)
            allow = rules(spec, "shell", "allow")[0]["match"]
            self.assertNotIn("git push*", allow, role)
        qa_allow = rules(ga.build("qa", OWNERSHIP), "shell", "allow")[0]["match"]
        self.assertIn("git add .qa*", qa_allow)
        self.assertNotIn("git add *", qa_allow)



class CheckGlobal(unittest.TestCase):
    """--check-global compares ~/.kiro/agents with the rendered specs and never writes."""

    def run_in_home(self, files: dict[str, str] | None):
        with tempfile.TemporaryDirectory() as tmp:
            home = Path(tmp)
            agents = home / ".kiro" / "agents"
            if files is not None:
                agents.mkdir(parents=True)
                for name, text in files.items():
                    (agents / name).write_text(text)
            with mock.patch.object(ga.Path, "home", return_value=home), \
                    mock.patch("builtins.print") as out:
                rc = ga.main(["--check-global"])
            printed = " ".join(str(a) for c in out.call_args_list for a in c.args)
            after = {p.name: p.read_text() for p in agents.glob("*.json")} if agents.is_dir() else None
        return rc, printed, after

    def test_current_copy_passes(self):
        files = {f"{r}.json": ga.render(r, OWNERSHIP) for r in ROLES}
        rc, printed, after = self.run_in_home(files)
        self.assertEqual((rc, printed), (0, ""))
        self.assertEqual(after, files)

    def test_stale_and_missing_roles_are_named_and_left_alone(self):
        files = {f"{r}.json": ga.render(r, OWNERSHIP) for r in ROLES}
        files["backend-dev.json"] = "{}\n"
        del files["qa.json"]
        rc, printed, after = self.run_in_home(files)
        self.assertEqual(rc, 1)
        self.assertIn("backend-dev", printed)
        self.assertIn("qa", printed)
        self.assertNotIn("frontend-dev", printed)
        self.assertEqual(after, files)

    def test_no_agents_folder_fails_without_creating_it(self):
        rc, printed, after = self.run_in_home(None)
        self.assertEqual(rc, 1)
        self.assertIsNone(after)


if __name__ == "__main__":
    unittest.main()
