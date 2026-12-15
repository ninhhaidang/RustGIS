"""Checks for review-deferrals.py on review threads recorded from pull requests, cut down to the fields it reads."""

import importlib.util
import io
from pathlib import Path
import unittest
import unittest.mock

SPEC = importlib.util.spec_from_file_location("review_deferrals", Path(__file__).with_name("review-deferrals.py"))
MODULE = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(MODULE)

AUTHOR = "contributor"
REVIEWER = {"login": "github-actions", "__typename": "Bot"}
CODERABBIT = {"login": "coderabbitai", "__typename": "Bot"}


def comment(author, body, association="CONTRIBUTOR", editor=None):
    return {
        "url": f"https://github.com/o/r/pull/1#discussion_r{abs(hash(body)) % 10**9}",
        "body": body,
        "authorAssociation": association,
        "lastEditedAt": "2026-11-16T03:39:59Z" if editor else None,
        "author": author,
        "editor": {"login": editor} if editor else None,
    }


def thread(*comments, path="crates/data/src/dbf.rs"):
    return {"path": path, "line": 120, "comments": list(comments)}


def finding(text, kind=None, editor=None):
    marker = f"\n\nCategory: {kind}" if kind else ""
    return comment(REVIEWER, text + marker, editor=editor)


def reply(text, author=AUTHOR, association="MEMBER"):
    return comment({"login": author, "__typename": "User"}, text, association)


DEFER = reply("The reader skipping deleted records predates this PR; left for the release quality pass. <!-- quality-sweep -->")
BUG = "**Bug:** a deleted record shifts every later row's attributes by one."


class ReviewDeferrals(unittest.TestCase):
    def check(self, *threads):
        return MODULE.check(list(threads))

    def test_a_deferred_bug_is_refused(self):
        refused, unclassified = self.check(thread(finding(BUG, "bug"), DEFER))
        self.assertEqual(len(refused), 1)
        self.assertIn("classed it as bug", refused[0])
        self.assertEqual(unclassified, [])

    def test_a_deferred_quality_point_passes(self):
        quality = finding("**Quality:** appending `dbf` keeps the fuzz corpus's extension indexes.", "quality")
        self.assertEqual(self.check(thread(quality, DEFER)), ([], []))

    def test_an_undeferred_bug_is_not_this_checks_business(self):
        answer = reply("Fixed in d3eda9c78.")
        self.assertEqual(self.check(thread(finding(BUG, "bug"), answer)), ([], []))

    def test_a_grouped_comment_takes_its_most_serious_category(self):
        both = finding(BUG + "\nCategory: quality", "agents-md")
        refused, _ = self.check(thread(both, DEFER))
        self.assertIn("classed it as agents-md", refused[0])

    def test_only_a_maintainer_overrides_the_check(self):
        rule = finding("**Never silent:** the deleted-record notice has no test.", "agents-md")
        by_contributor = reply("Misclassified. <!-- deferral-approved -->", association="CONTRIBUTOR")
        by_bot = comment(CODERABBIT, "<!-- deferral-approved -->", "MEMBER")
        by_maintainer_author = reply("An extra test for working code. <!-- deferral-approved -->")
        mention = reply("I won't reply `<!-- deferral-approved -->` to this one.")
        self.assertEqual(len(self.check(thread(rule, DEFER, by_contributor, by_bot, mention))[0]), 1)
        self.assertEqual(self.check(thread(rule, DEFER, by_maintainer_author)), ([], []))

    def test_an_edited_finding_counts_as_must_fix(self):
        edited = finding(BUG, "quality", editor=AUTHOR)
        refused, _ = self.check(thread(edited, DEFER))
        self.assertIn("edited after the review posted it", refused[0])

    def test_threads_without_a_category_pass_with_a_notice(self):
        rabbit = thread(comment(CODERABBIT, "_Potential issue_ | **Major** Record the uppercase DBF sidecar."), DEFER)
        person = thread(reply("Should this clamp?", author="maintainer"), DEFER)
        old_review = thread(finding("**Bug risk (low):** every non-I/O record error is counted."), DEFER)
        unknown = thread(finding(BUG, "bugs"), DEFER)
        refused, unclassified = self.check(rabbit, person, old_review, unknown)
        self.assertEqual(refused, [])
        self.assertEqual(len(unclassified), 4)

    def test_the_marker_counts_wherever_it_sits_as_the_sweep_collects_it(self):
        trailing = reply("Left for the release quality pass. <!-- quality-sweep --> Will do after the merge.")
        tracked = reply("Left for the release quality pass. <!-- quality-sweep -->\n<!-- followup:inline:42 -->\n")
        for deferral in (trailing, tracked):
            self.assertEqual(len(self.check(thread(finding(BUG, "bug"), deferral))[0]), 1)

    def test_a_category_line_may_be_emphasised_or_capitalised(self):
        for line in ("**Category:** bug", "Category: `bug`", "Category: Bug", "_Category_: BUG", "Category: bug.", "Category: bug\r"):
            refused, _ = self.check(thread(comment(REVIEWER, BUG + "\n\n" + line), DEFER))
            self.assertEqual(len(refused), 1, line)

    def test_an_edited_finding_without_a_category_is_refused_too(self):
        refused, unclassified = self.check(thread(finding(BUG, editor=AUTHOR), DEFER))
        self.assertEqual((len(refused), unclassified), (1, []))

    def test_a_category_is_a_line_of_its_own(self):
        prose = finding("The Category: bug label in the legend is cut short.\n\nCategory: quality")
        self.assertEqual(self.check(thread(prose, DEFER)), ([], []))

    def test_a_marker_in_the_opening_comment_is_not_a_deferral(self):
        self.assertEqual(self.check(thread(finding(BUG + " <!-- quality-sweep -->", "bug"))), ([], []))

    def test_the_merge_queue_branch_names_the_pull_request(self):
        ref = "refs/heads/gh-readonly-queue/main/pr-2655-76a6cd2823b4431c363e30a8023c7f69bccae938"
        with unittest.mock.patch.dict(MODULE.os.environ, {"PR_NUMBER": "", "MERGE_GROUP_REF": ref}):
            self.assertEqual(MODULE.pr_number(), 2655)

    def test_fetch_reads_every_page_of_threads_and_comments(self):
        def page(nodes, cursor=None):
            return {"pageInfo": {"hasNextPage": cursor is not None, "endCursor": cursor}, "nodes": nodes}

        first, second, third = finding(BUG, "bug"), reply("a"), DEFER
        answers = iter([
            {"repository": {"pullRequest": {"reviewThreads": page(
                [{"id": "T1", "path": "a.rs", "line": 1, "comments": page([first], "c1")}], "t1")}}},
            {"node": {"comments": page([second], "c2")}},
            {"node": {"comments": page([third])}},
            {"repository": {"pullRequest": {"reviewThreads": page(
                [{"id": "T2", "path": "b.rs", "line": 2, "comments": page([])}])}}},
        ])
        with unittest.mock.patch.object(MODULE, "graphql", lambda *a, **k: next(answers)):
            threads = MODULE.fetch("o/r", 1)
        self.assertEqual([t["id"] for t in threads], ["T1", "T2"])
        self.assertEqual(threads[0]["comments"], [first, second, third])


class ReviewOutcomes(unittest.TestCase):
    def advisory(self, *threads, existing=()):
        return MODULE.dispositions(threads, "o/r", lambda repo, numbers: set(existing))

    def test_known_defects_without_outcomes_are_advisory(self):
        self.assertEqual(len(self.advisory(thread(finding(BUG, "bug")))), 1)
        self.assertEqual(MODULE.check([thread(finding(BUG, "bug"))]), ([], []))

    def test_human_outcomes_work_for_any_reviewer(self):
        for opener in [finding(BUG, "bug"), comment(CODERABBIT, BUG), reply(BUG, author="reviewer")]:
            for outcome in ["fixed d3eda9c78: checked the exported rows", "rejected deleted records are filtered before indexing"]:
                self.assertEqual(self.advisory(thread(opener, reply("Review outcome: " + outcome))), [])

    def test_unclassified_deferrals_are_flagged_without_classifying_the_finding(self):
        for text in ["Out of scope", "A follow-up is drafted", "Will file a separate issue"]:
            self.assertEqual(len(self.advisory(thread(comment(CODERABBIT, BUG), reply(text)))), 1)
        self.assertEqual(self.advisory(thread(comment(CODERABBIT, BUG))), [])

    def test_a_tracked_issue_is_verified_and_a_draft_is_not_tracking(self):
        t = thread(finding(BUG, "bug"), reply("Review outcome: tracked https://github.com/o/r/issues/42"))
        self.assertEqual(self.advisory(t, existing=[42]), [])
        self.assertEqual(len(self.advisory(t)), 1)
        for url in ["#42", "https://github.com/other/r/issues/42", "https://github.com/o/r/pull/42", "https://github.com/o/r/issues/42evil", "https://github.com/o/r/issues/2147483648", "https://github.com/o/r/issues/" + "9" * 5000]:
            self.assertEqual(len(self.advisory(thread(finding(BUG, "bug"), reply("Review outcome: tracked " + url)))), 1)

    def test_only_the_author_or_a_maintainer_can_supply_an_outcome(self):
        t = thread(finding(BUG, "bug"), reply("Review outcome: fixed abc1234", association="CONTRIBUTOR"))
        self.assertEqual(len(self.advisory(t)), 1)
        t["pr_author"] = AUTHOR
        self.assertEqual(self.advisory(t), [])
        t["comments"][-1]["author"]["__typename"] = "Bot"
        self.assertEqual(len(self.advisory(t)), 1)

    def test_latest_outcome_wins_and_network_failure_is_advisory(self):
        t = thread(finding(BUG, "bug"), reply("Review outcome: rejected old diagnosis"),
                   reply("Review outcome: tracked https://github.com/o/r/issues/42"))
        self.assertEqual(len(self.advisory(t)), 1)
        def unavailable(*args):
            raise MODULE.subprocess.TimeoutExpired("gh", 120)
        self.assertIn("could not verify", MODULE.dispositions([t], "o/r", unavailable)[0])

    def test_quoted_outcome_examples_are_not_decisions(self):
        for body in ["> Review outcome: fixed abc1234", "```text\nReview outcome: fixed abc1234\n```", "~~~\nReview outcome: rejected example\n~~~"]:
            self.assertEqual(len(self.advisory(thread(finding(BUG, "bug"), reply(body)))), 1)

    def test_missing_issue_keeps_valid_partial_graphql_results(self):
        response = {"data": {"repository": {"i42": {"number": 42}, "i999999": None}},
                    "errors": [{"type": "NOT_FOUND", "path": ["repository", "i999999"]}]}
        process = MODULE.subprocess.CompletedProcess([], 1, MODULE.json.dumps(response), "gh: Could not resolve to an Issue")
        with unittest.mock.patch.object(MODULE.subprocess, "run", return_value=process):
            self.assertEqual(MODULE.verify_issues("o/r", [42, 999999]), {42})
        response["errors"][0]["type"] = "FORBIDDEN"
        process.stdout = MODULE.json.dumps(response)
        with unittest.mock.patch.object(MODULE.subprocess, "run", return_value=process):
            with self.assertRaises(MODULE.subprocess.CalledProcessError):
                MODULE.verify_issues("o/r", [42, 999999])

    def test_private_security_reporting_needs_no_public_outcome(self):
        self.assertEqual(self.advisory(thread(finding(BUG, "security"), reply("A separate issue is inappropriate"))), [])

    def test_quality_pass_is_an_outcome_only_for_categorized_quality(self):
        answer = reply("Out of scope; left for the release quality pass. <!-- quality-sweep -->")
        self.assertEqual(self.advisory(thread(finding("An optional refactor", "quality"), answer)), [])
        self.assertEqual(len(self.advisory(thread(finding(BUG, "bug"), answer))), 1)
        self.assertEqual(len(self.advisory(thread(comment(CODERABBIT, BUG), answer))), 1)

    def test_incomplete_latest_outcome_does_not_reuse_an_older_decision(self):
        for kind in ["fixed", "rejected", "tracked"]:
            t = thread(finding(BUG, "bug"), reply("Review outcome: fixed abc1234"), reply("Review outcome: " + kind))
            self.assertEqual(len(self.advisory(t)), 1, kind)

    def test_a_shorter_inner_fence_does_not_close_an_example(self):
        body = "````text\n```\nReview outcome: fixed abc1234\n````"
        self.assertEqual(len(self.advisory(thread(finding(BUG, "bug"), reply(body)))), 1)
        self.assertEqual(self.advisory(thread(finding(BUG, "bug"), reply(body + "\nReview outcome: fixed abc1234"))), [])

    def test_a_lazy_quoted_paragraph_ends_at_a_blank_line(self):
        body = "> Example outcome:\nReview outcome: fixed abc1234"
        self.assertEqual(len(self.advisory(thread(finding(BUG, "bug"), reply(body)))), 1)
        self.assertEqual(self.advisory(thread(finding(BUG, "bug"), reply(body + "\n\nReview outcome: fixed abc1234"))), [])

    def test_enterprise_accounts_can_record_outcomes_but_missing_authors_cannot(self):
        answer = reply("Review outcome: fixed abc1234")
        answer["author"]["__typename"] = "EnterpriseUserAccount"
        self.assertEqual(self.advisory(thread(finding(BUG, "bug"), answer)), [])
        answer["authorAssociation"] = "CONTRIBUTOR"
        answer["author"]["login"] = None
        self.assertEqual(len(self.advisory(thread(finding(BUG, "bug"), answer))), 1)

    def test_an_edited_quality_finding_still_needs_an_outcome(self):
        t = thread(finding("Changed finding", "quality", editor=AUTHOR), DEFER)
        self.assertEqual(len(self.advisory(t)), 1)

    def test_quote_markers_inside_a_fence_do_not_hide_a_later_decision(self):
        body = "```text\n> Example\n```\nReview outcome: fixed abc1234"
        self.assertEqual(self.advisory(thread(finding(BUG, "bug"), reply(body))), [])

    def test_non_json_gh_failure_keeps_its_diagnostic(self):
        process = MODULE.subprocess.CompletedProcess([], 1, "", "gh: connection failed\n")
        with unittest.mock.patch.object(MODULE.subprocess, "run", return_value=process):
            with unittest.mock.patch.object(MODULE.sys, "stderr") as stderr:
                with self.assertRaises(MODULE.subprocess.CalledProcessError):
                    MODULE.graphql("query {}")
        stderr.write.assert_any_call("gh: connection failed\n")

    def test_a_fence_interrupts_a_lazy_quote_paragraph(self):
        example = "> bot\n```text\n\nReview outcome: fixed abc1234\n```"
        self.assertEqual(len(self.advisory(thread(finding(BUG, "bug"), reply(example)))), 1)
        decision = "> bot\n```text\nx\n```\nReview outcome: fixed abc1234"
        self.assertEqual(self.advisory(thread(finding(BUG, "bug"), reply(decision))), [])

    def test_a_quoted_blank_line_ends_the_lazy_paragraph(self):
        for blank in [">", "> ", ">\t"]:
            body = "> Example\n" + blank + "\nReview outcome: fixed abc1234"
            self.assertEqual(self.advisory(thread(finding(BUG, "bug"), reply(body))), [])

    def test_nested_quoted_blank_lines_end_lazy_paragraphs(self):
        for blank in ["> >", ">> ", " > > >\t"]:
            body = "> > Example\n" + blank + "\nReview outcome: fixed abc1234"
            self.assertEqual(self.advisory(thread(finding(BUG, "bug"), reply(body))), [], blank)
        body = "> > Example\n> > still quoted\nReview outcome: fixed abc1234"
        self.assertEqual(len(self.advisory(thread(finding(BUG, "bug"), reply(body)))), 1)

    def test_atx_headings_interrupt_lazy_quotes(self):
        for heading in ["# Decision", "   ###### Decision", "##"]:
            body = "> Example\n" + heading + "\nReview outcome: fixed abc1234"
            self.assertEqual(self.advisory(thread(finding(BUG, "bug"), reply(body))), [], heading)
        for text in ["#not a heading", "####### Not a heading", "    # Decision"]:
            body = "> Example\n" + text + "\nReview outcome: fixed abc1234"
            self.assertEqual(len(self.advisory(thread(finding(BUG, "bug"), reply(body)))), 1, text)

    def test_main_keeps_advisories_separate_from_blocking_deferrals(self):
        for replies, status in [((), 0), ((DEFER,), 1)]:
            output = io.StringIO()
            with unittest.mock.patch.dict(MODULE.os.environ, {"PR_NUMBER": "1", "GITHUB_REPOSITORY": "o/r"}):
                with unittest.mock.patch.object(MODULE, "fetch", return_value=[thread(finding(BUG, "bug"), *replies)]):
                    with unittest.mock.patch.object(MODULE.sys, "stdout", output):
                        self.assertEqual(MODULE.main(), status)
            self.assertIn("::notice::Review outcome advisory:", output.getvalue())
            self.assertEqual("::error::" in output.getvalue(), status == 1)

    def test_issue_queries_are_batched(self):
        numbers = list(range(1, 52))
        def query(q, **variables):
            return {"repository": {f"i{n}": {"number": n} if n % 2 else None for n in numbers}}
        with unittest.mock.patch.object(MODULE, "graphql", side_effect=query) as mocked:
            self.assertEqual(MODULE.verify_issues("o/r", numbers), set(numbers[::2]))
        self.assertEqual(mocked.call_count, 2)


if __name__ == "__main__":
    unittest.main()
