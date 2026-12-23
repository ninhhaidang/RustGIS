---
name: review-replies
description: Replying to review comments on a RustGIS pull request. Decides what to fix in the pull request, what goes to a follow-up issue, and what waits for the release quality pass, and how to mark that.
---

# Replying to review comments

## What to fix in the pull request
- Fix what a review shows wrong with a failing test or a trace through the code: bugs, crash
  paths, silent data loss, a broken rule from `AGENTS.md`.
- From the fourth reviewed commit (one that has received a review), push again only for a finding
  that breaks Never crash, Never silent or security, or produces wrong results, in realistic use.
  Give any other bug a follow-up issue linked in its thread, and send suggested new behaviour to an
  issue.
- When fixes to one change keep drawing findings about themselves, that is churn: stop patching,
  narrow the change or refuse the case with a notice (even from the fourth reviewed commit), and
  say so in the pull request.

## What may wait
A quality point (style, naming, wording, a refactor, an extra test for code that works) may wait
for the **release quality pass**, where maintainers handle them together before each release.
Reply that it's left for the release quality pass, end the reply with `<!-- quality-sweep -->`,
and leave it out of the next push.

The Claude review ends each inline finding with its category (a last line such as
`Category: bug`). CI's `Preflight` job (`No defect left for the release quality pass`) fails when
the marker answers a `bug`, `security` or `agents-md` finding, or one edited since it was posted.
A maintainer overrides it for one finding by ending a reply in its thread with
`<!-- deferral-approved -->`.

## Recording the outcome
The same check reports, as advice, categorized defects and human deferrals with no recorded
outcome. Record fixed evidence, a rejection reason, or a verified issue link as
[Review outcomes](../../../docs/maintaining.md#review-outcomes) describes.
