import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))

import oxidize_dispatch as d  # noqa: E402
import spec_sync as s  # noqa: E402

ROOT = Path(__file__).resolve().parents[3]


# An oxidize-style tasks.md (oxidize has no committed specs yet, so the parser is
# tested against this fixture rather than a file under .kiro/specs).
PILOT = """# Tasks: 01 Pilot

Each task is one GitHub issue, worked by one agent.

- [x] 1. Add a health endpoint **(pilot ticket)**
  - Agent: `backend-dev` · Depends on: none
  - Scope: `src/handlers/health.rs`, `src/main.rs`, `tests/oxi_1_health.rs`
  - Acceptance:
    - `GET /api/health` returns 200 with the version.
  - Validation: `cargo test --test oxi_1_health`

- [ ] 2. Show the backend version in the footer
  - Agent: `frontend-dev` · Depends on: 1
  - Scope: `static/js/footer.js`
  - Acceptance: the footer shows the version from `/api/health`.

- [ ] 3. Cache the health response
  - Agent: `backend-dev` · Depends on: 1, 2
  - Acceptance: a second call within 5 s is served from the cache.

## Notes

Free text after the tasks.
"""


class Parse(unittest.TestCase):
    def test_pilot_spec(self):
        tasks = s.parse_tasks("01-pilot", PILOT)
        self.assertEqual([t.number for t in tasks], [1, 2, 3])
        self.assertEqual(tasks[0].title, "Add a health endpoint")
        self.assertEqual(tasks[0].issue_title, "[backend-dev] Add a health endpoint")
        self.assertEqual(tasks[0].key, "01-pilot/1")
        self.assertEqual(tasks[0].depends, [])
        self.assertEqual(tasks[1].depends, [1])
        self.assertEqual(tasks[2].depends, [1, 2])
        self.assertEqual([t.agent for t in tasks], ["backend-dev", "frontend-dev", "backend-dev"])
        self.assertIn("Acceptance:", tasks[0].detail)
        self.assertNotIn("Free text", tasks[2].detail)

    def test_task_without_agent_is_an_error(self):
        with self.assertRaises(ValueError):
            s.parse_tasks("01-pilot", "- [ ] 1. No agent\n  - Scope: x\n")


class Plan(unittest.TestCase):
    def test_marks_by_title_then_creates_rest(self):
        tasks = s.parse_tasks("01-pilot", PILOT)
        existing = [{"number": 1, "title": tasks[0].issue_title, "body": "old body"}]
        actions = s.plan(tasks, existing)
        self.assertEqual(actions[0][0], "mark")
        self.assertEqual([a for a, *_ in actions[1:]], ["create"] * (len(tasks) - 1))

    def test_marker_makes_it_idempotent(self):
        tasks = s.parse_tasks("01-pilot", PILOT)
        existing = [{"number": 10 + t.number, "title": t.issue_title,
                     "body": f"<!-- spec-task: {t.key} -->"} for t in tasks]
        self.assertEqual(s.plan(tasks, existing), [])

    def test_body_links_the_oxidize_repo(self):
        self.assertEqual(s.REPO_URL, "https://github.com/devclef/oxidize/blob/main")
        t = s.Task("01-pilot", 2, "x", "frontend-dev", [1], "detail")
        body = s.issue_body(t, [7])
        self.assertIn("(https://github.com/devclef/oxidize/blob/main/.kiro/specs/01-pilot/tasks.md)", body)
        self.assertIn("**Agent:** frontend-dev", body)
        self.assertIn("**Depends on:** #7", body)

    def test_body_dependencies_parse_for_dispatcher(self):
        t = s.Task("01-pilot", 6, "x", "backend-dev", [4, 5], "detail")
        self.assertEqual(d.parse_dependencies(s.issue_body(t, [5, 6])), [5, 6])
        self.assertEqual(d.parse_dependencies(s.issue_body(t, [])), [])

    def test_body_has_no_validation_section(self):
        t = s.Task("01-pilot", 6, "x", "backend-dev", [], "detail")
        body = s.issue_body(t, [])
        self.assertNotIn("## Validation", body)
        self.assertIn("## Task\n\ndetail", body)
        self.assertIn(f"<!-- spec-task: {t.key} -->", body)


class Checks(unittest.TestCase):
    def test_check_state(self):
        self.assertEqual(d.check_state([]), "pending")
        self.assertEqual(d.check_state([{"status": "in_progress"}]), "pending")
        old = {"status": "completed", "conclusion": "failure", "started_at": "1"}
        new = {"status": "completed", "conclusion": "success", "started_at": "2"}
        self.assertEqual(d.check_state([old, new]), "success")


class Tick(unittest.TestCase):
    def test_ticks_only_done_tasks_and_never_unticks(self):
        text = "- [ ] 1. A\n  - Agent: `x`\n- [x] 2. B\n- [ ] 3. C\n"
        self.assertEqual(s.tick_text(text, {1, 2}), "- [x] 1. A\n  - Agent: `x`\n- [x] 2. B\n- [ ] 3. C\n")
        self.assertEqual(s.tick_text(text, set()), text)

    def test_only_completed_issues_count(self):
        body = "<!-- spec-task: a/1 -->"
        issues = [
            {"state": "closed", "state_reason": "completed", "body": body},
            {"state": "closed", "state_reason": "not_planned", "body": "<!-- spec-task: a/2 -->"},
            {"state": "open", "state_reason": None, "body": "<!-- spec-task: a/3 -->"},
            {"state": "closed", "state_reason": "completed", "body": "no marker"},
        ]
        self.assertEqual(s.completed_keys(issues), {"a/1"})

    def test_ticks_sub_items_of_done_tasks_only(self):
        text = (
            "- [ ] 1. A\n  - Agent: `x`\n  - [ ] 1.1 first\n    - [ ] nested\n"
            "  - [ ]* 1.2 optional\n  - [ ] 1.3 skipped **Not done:** no test on main.\n"
            "- [ ] 2. B\n  - [ ] 2.1 open\n## Notes\n  - [ ] stray\n"
        )
        self.assertEqual(
            s.tick_text(text, {1}),
            "- [x] 1. A\n  - Agent: `x`\n  - [x] 1.1 first\n    - [x] nested\n"
            "  - [x]* 1.2 optional\n  - [ ] 1.3 skipped **Not done:** no test on main.\n"
            "- [ ] 2. B\n  - [ ] 2.1 open\n## Notes\n  - [ ] stray\n",
        )

    def test_ticked_parent_already_ticked_still_ticks_sub_items(self):
        text = "- [x] 3. C\n  - [ ] 3.1 a\n"
        self.assertEqual(s.tick_text(text, {3}), "- [x] 3. C\n  - [x] 3.1 a\n")
        self.assertEqual(s.tick_text(text, set()), text)


if __name__ == "__main__":
    unittest.main()
