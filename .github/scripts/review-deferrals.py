"""Fails a pull request that leaves a defect for the release quality pass.

A review point may wait for the release quality pass when the reply to it ends with
`<!-- quality-sweep -->`, but only a quality point may (`.agents/skills/review-replies`). The Claude
review (claude-code-review.yml, posting as github-actions) ends each inline finding with its
category, a last line `Category: bug` and so on, so the reviewer classifies a finding and the
author doesn't. This check refuses a deferral reply in a thread that the reviewer opened with a
`bug`, `security` or `agents-md` finding, or whose opening comment someone else has since edited.

Threads opened by anyone else (CodeRabbit, people) or by a review from before categories carry no
category and are let through: a reviewer there can answer the reply. They are listed in a notice.
An edited review finding is refused whatever category it now shows, since the edit may have
removed or changed it; the override below settles a harmless edit.

`performance` is left out on purpose: a faster path may wait. A performance finding that is also a
crash path or breaks "Size for real data" carries `bug` or `agents-md`, the more serious category.

Both markers err towards refusing. The deferral marker counts wherever it sits in a reply, as the
release quality pass collects it, so a reply that only mentions it is refused too: reword it. The
override counts only when it ends its reply, so a mention doesn't approve.

A maintainer overrides the check for a finding, misclassified or accepted as it is, by replying in
its thread with `<!-- deferral-approved -->`. A maintainer here is the repository's owner, a member
of its organization or a collaborator, as GitHub labels the reply. The author may be that maintainer: the
override is a deliberate, recorded decision, not a second opinion.

CI runs this on each push and again in the merge queue, which sees replies posted after the last
push. Explicit human review outcomes are also checked as advisories (see
`docs/maintaining.md`, Review outcomes); these never change the blocking deferral rule.
It needs GH_TOKEN (read access to pull requests), GITHUB_REPOSITORY, and PR_NUMBER or, in the
merge queue, MERGE_GROUP_REF.
"""

import json
import os
import re
import subprocess
import sys

DEFER = "<!-- quality-sweep -->"
APPROVE = "<!-- deferral-approved -->"
# Visible text on a line of its own: the review's inline-comment tool strips hidden comments.
# Markdown emphasis and code marks around the label or the value, and capitals, are let through.
CATEGORY = re.compile(r"^[*_`]*Category[*_`]*:[*_` \t]*([A-Za-z-]+)[*_`]*\.?[ \t\r]*$", re.M)
MUST_FIX = {"bug", "security", "agents-md"}
MAY_WAIT = {"performance", "quality"}
REVIEWER = "github-actions"
MAINTAINERS = {"OWNER", "MEMBER", "COLLABORATOR"}
QUEUE_REF = re.compile(r"/pr-(\d+)-[0-9a-f]{40}$")

THREADS = """
query($owner: String!, $name: String!, $number: Int!, $endCursor: String) {
  repository(owner: $owner, name: $name) {
    pullRequest(number: $number) {
      author { login }
      reviewThreads(first: 50, after: $endCursor) {
        pageInfo { hasNextPage endCursor }
        nodes { id path line originalLine comments(first: 100) { %s } }
      }
    }
  }
}
"""
COMMENTS = """pageInfo { hasNextPage endCursor }
  nodes { url body authorAssociation lastEditedAt author { login __typename } editor { login } }"""
MORE_COMMENTS = """
query($id: ID!, $endCursor: String) {
  node(id: $id) { ... on PullRequestReviewThread { comments(first: 100, after: $endCursor) { %s } } }
}
"""


def is_reviewer(comment):
    """Whether a comment was posted by the Claude review workflow's bot account."""
    author = comment.get("author") or {}
    return author.get("login") == REVIEWER and author.get("__typename") == "Bot"


def category(opening):
    """The category a reviewer finding gives itself: the most serious of its markers, or None."""
    if not is_reviewer(opening):
        return None
    found = [c.lower() for c in CATEGORY.findall(opening.get("body") or "")]
    found = [c for c in found if c in MUST_FIX | MAY_WAIT]  # an unknown word is no category
    serious = [c for c in found if c in MUST_FIX]
    return (serious or found or [None])[0]


def edited_by_someone_else(opening):
    """Whether a human or other account edited the reviewer's comment, which may have changed its category."""
    if not opening.get("lastEditedAt"):
        return False
    return ((opening.get("editor") or {}).get("login")) != REVIEWER


def approved(replies):
    """Whether a maintainer overrode the check for the thread's deferral."""
    for reply in replies:
        author = reply.get("author") or {}
        if (
            (reply.get("body") or "").rstrip().endswith(APPROVE)
            and author.get("__typename") != "Bot"
            and reply.get("authorAssociation") in MAINTAINERS
        ):
            return True
    return False


def check(threads):
    """Sorts the threads that hold a deferral reply into (refused, unclassified) lists of messages."""
    refused, unclassified = [], []
    for thread in threads:
        comments = thread.get("comments") or []
        if not comments:
            continue
        opening, replies = comments[0], comments[1:]
        deferral = next((r for r in replies if DEFER in (r.get("body") or "")), None)
        if deferral is None:
            continue
        where = f"{thread.get('path')}:{thread.get('line') or thread.get('originalLine') or '?'}"
        if not is_reviewer(opening):
            unclassified.append(f"{where} ({(opening.get('author') or {}).get('login', 'ghost')}): {deferral.get('url')}")
            continue
        kind = category(opening)
        if edited_by_someone_else(opening):
            reason = "its finding was edited after the review posted it"
        elif kind in MUST_FIX:
            reason = f"the reviewer classed it as {kind}"
        else:
            if kind is None:
                unclassified.append(f"{where} (review without a category): {deferral.get('url')}")
            continue
        if not approved(replies):
            refused.append(f"{where}: left for the release quality pass, but {reason}. {deferral.get('url')}")
    return refused, unclassified


# An outcome is an explicit human decision, independent of a review bot's wording.
OUTCOME = re.compile(r"^Review outcome: (fixed|rejected|tracked)(?:[ \t]+(.*))?$", re.M)
DEFERRED = re.compile(r"\b(out of scope|follow[- ]up|separate issue)\b", re.I)


def outcome_text(body):
    """Ignores quoted/template examples; outcomes are unquoted lines outside fenced code."""
    lines, fence, quoted = [], None, False
    for line in body.splitlines():
        marker = re.match(r"^ {0,3}(`{3,}|~{3,})(.*)$", line)
        if fence is not None:
            if (marker and marker[1][0] == fence[0] and len(marker[1]) >= len(fence)
                    and not marker[2].strip()):
                fence = None
            continue
        stripped = line.lstrip()
        if not stripped:
            quoted = False
        if stripped.startswith(">"):
            quoted = re.fullmatch(r"(?:>[ \t]*)+", stripped) is None
            continue
        if marker or re.match(r"^ {0,3}#{1,6}(?:[ \t]|$)", line):
            quoted = False
        if quoted:
            continue  # Includes a lazy continuation of a quoted paragraph.
        if marker:
            fence = marker[1]
        else:
            lines.append(line)
    return "\n".join(lines)


def dispositions(threads, repo, verify_issues):
    """Advisory gaps in accepted outcomes; never guesses that an unclassified finding is a bug."""
    notices, tracked = [], []
    issue_url = re.compile(r"https://github\.com/" + re.escape(repo) + r"/issues/([1-9][0-9]*)", re.I)
    for thread in threads:
        comments = thread.get("comments") or []
        if not comments:
            continue
        opening, replies = comments[0], comments[1:]
        if category(opening) == "security":
            continue  # Public tracking is inappropriate for private vulnerability reports.
        human = [r for r in replies if (r.get("author") or {}).get("__typename") in {"User", "EnterpriseUserAccount"}
                 and (r.get("authorAssociation") in MAINTAINERS
                      or (thread.get("pr_author") and (r.get("author") or {}).get("login") == thread["pr_author"]))]
        # Unknown reviewers still participate through a human's explicit deferral or outcome.
        outcomes = [(r, m) for r in human for m in OUTCOME.finditer(outcome_text(r.get("body") or ""))]
        deferred = any(DEFERRED.search(outcome_text(r.get("body") or "")) for r in human)
        edited = is_reviewer(opening) and edited_by_someone_else(opening)
        if not outcomes and not edited and category(opening) in MAY_WAIT and any(DEFER in (r.get("body") or "") for r in human):
            continue  # The existing quality-pass disposition is sufficient for a quality point.
        if not outcomes and category(opening) not in MUST_FIX and not edited and not deferred:
            continue
        where = opening.get("url") or f"{thread.get('path')}:{thread.get('line')}"
        if not outcomes:
            notices.append(f"{where}: no explicit review outcome; use fixed with evidence, rejected with a reason, or tracked with an issue URL")
            continue
        _, outcome = outcomes[-1]
        kind, detail = outcome.groups()
        detail = detail or ""
        if kind == "tracked":
            match = issue_url.fullmatch(detail.strip())
            if match is None or len(match[1]) > 10 or int(match[1]) > 2_147_483_647:
                notices.append(f"{where}: tracked outcome needs an issue URL in {repo}")
            else:
                tracked.append((where, int(match[1])))
        elif not detail.strip():
            notices.append(f"{where}: {kind} outcome needs evidence or a reason")
    if tracked:
        try:
            existing = verify_issues(repo, sorted({number for _, number in tracked}))
        except (subprocess.SubprocessError, KeyError, TypeError, ValueError):
            notices.extend(f"{where}: could not verify the tracked issue; check its link" for where, _ in tracked)
        else:
            notices.extend(f"{where}: tracked issue does not exist, is a pull request, or is not accessible" for where, number in tracked if number not in existing)

    return notices


def verify_issues(repo, numbers):
    """Verifies same-repository issues in batches; a repeated link costs no extra query."""
    owner, name = repo.split("/", 1)
    existing = set()
    for at in range(0, len(numbers), 50):
        batch = numbers[at:at + 50]
        fields = " ".join(f"i{n}: issue(number: {n}) {{ number }}" for n in batch)
        query = "query($owner: String!, $name: String!) { repository(owner: $owner, name: $name) { " + fields + " } }"
        result = graphql(query, allow_missing=True, owner=owner, name=name)["repository"]
        existing.update(n for n in batch if result[f"i{n}"])
    return existing


def graphql(query, allow_missing=False, **variables):
    """Runs one GraphQL query through the gh CLI and returns its data."""
    args = ["gh", "api", "graphql", "-f", f"query={query}"]
    for key, value in variables.items():
        args += ["-F" if isinstance(value, int) else "-f", f"{key}={value}"]
    result = subprocess.run(args, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True, timeout=120)
    try:
        response = json.loads(result.stdout)
    except ValueError:
        if result.returncode:
            print(result.stderr, file=sys.stderr, end="")
            raise subprocess.CalledProcessError(result.returncode, args) from None
        raise
    errors = response.get("errors") or []
    missing_only = errors and all(error.get("type") == "NOT_FOUND" for error in errors)
    if result.returncode and not (allow_missing and response.get("data") and missing_only):
        print(result.stderr, file=sys.stderr, end="")
        raise subprocess.CalledProcessError(result.returncode, args)
    return response["data"]


def fetch(repo, number):
    """The pull request's review threads, every comment of each in order."""
    owner, name = repo.split("/", 1)
    threads, cursor = [], None
    while True:
        extra = {"endCursor": cursor} if cursor else {}
        pr = graphql(THREADS % COMMENTS, owner=owner, name=name, number=number, **extra)["repository"]["pullRequest"]
        page = pr["reviewThreads"]
        for node in page["nodes"]:
            comments, more = node["comments"]["nodes"], node["comments"]["pageInfo"]
            while more["hasNextPage"]:
                rest = graphql(MORE_COMMENTS % COMMENTS, id=node["id"], endCursor=more["endCursor"])["node"]["comments"]
                comments, more = comments + rest["nodes"], rest["pageInfo"]
            threads.append({**node, "comments": comments, "pr_author": (pr.get("author") or {}).get("login")})
        if not page["pageInfo"]["hasNextPage"]:
            return threads
        cursor = page["pageInfo"]["endCursor"]


def pr_number():
    """The pull request to check, from PR_NUMBER or the merge queue's branch name."""
    if os.environ.get("PR_NUMBER"):
        return int(os.environ["PR_NUMBER"])
    match = QUEUE_REF.search(os.environ.get("MERGE_GROUP_REF", ""))
    if match is None:
        raise SystemExit("::error::No PR_NUMBER, and MERGE_GROUP_REF names no pull request.")
    return int(match.group(1))


def escape(text):
    """Text for a workflow command line: a path with a newline must not start a command of its own."""
    return text.replace("%", "%25").replace("\r", "%0D").replace("\n", "%0A")


def main():
    """Checks the pull request and exits 1 if it defers a finding that must be fixed."""
    number = pr_number()
    repo = os.environ["GITHUB_REPOSITORY"]
    threads = fetch(repo, number)
    refused, unclassified = check(threads)
    for line in dispositions(threads, repo, verify_issues):
        print(f"::notice::Review outcome advisory: {escape(line)}")
    for line in unclassified:
        print(f"::notice::Deferred without a review category, not checked: {escape(line)}")
    for line in refused:
        print(f"::error::{escape(line)}")
    if refused:
        print(
            f"#{number} leaves {len(refused)} finding(s) that must be fixed for the release quality pass. "
            "Fix each in the pull request and take the marker out of the reply; for a defect too large "
            "for it, link a filed issue in the reply instead of the marker. To let one wait all the same, "
            "a maintainer replies in its thread with <!-- deferral-approved -->. "
            "Then run the checks again (re-run the job, or queue the pull request again)."
        )
        return 1
    print(f"#{number}: no deferral to the release quality pass is on a finding that must be fixed.")
    return 0


if __name__ == "__main__":
    sys.exit(main())
