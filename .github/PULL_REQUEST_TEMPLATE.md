<!--
PR title follows the commit rules in .agents/skills/contribution-flow/SKILL.md:
imperative observable outcome, no Conventional Commits type: prefix, ~70 chars max.
Example: Keep active lease scopes intact on partial update
-->

## Summary

<!-- Explain why this change is needed and its observable outcome. -->

## Linked Issue

<!-- Replace with Closes #<number>, or remove if no Issue applies. -->

Closes #

## Verification

<!-- Commands run and key scenarios verified. -->

- [ ] Required local gate passes (`make check`, `make test`, `hk check --all`)
- [ ] Tests cover the change

## Checklist

- [ ] PR title describes the observable outcome and follows repository commit rules
- [ ] Branch is rebased onto latest `origin/main` and intermediate commits are squashed into clean, atomic commit(s) before merge
- [ ] `skills/coord/` stays in sync with CLI flags, JSON output contracts, and error codes
- [ ] `CHANGELOG.md` updated under `## Unreleased` for user-visible changes (or N/A)
- [ ] No unrelated changes mixed in
