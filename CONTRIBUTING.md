# Contributing

Thanks for wanting to help. Before you send a change, please read this: Lightair is
dual-licensed (`LICENSING.md`), so contributions work a little differently from a plain GPL
project.

## The contributor licence agreement

A contribution can be merged only after its author has agreed to the Lightair Contributor
Licence Agreement (Lightair Core's `docs/CLA.md`:
https://github.com/Lightair-Project/lightair-core/blob/main/docs/CLA.md). The same agreement
covers Lightair and Lightair Core. In short, you keep the copyright in your work, and you give
the copyright holder the right to license your contribution under the GPL and under other terms,
including commercial ones.

Without that agreement, a contribution can't be used on both sets of terms, so it can't be
merged, however good it is.

You sign it on your first pull request to each repository (Lightair and Lightair Core keep their
own records): the CLA check asks you to, and you sign by posting the comment it gives. The
signature covers every later contribution to that repository. Issues, ideas and bug reports need
no signature.

## What a good change looks like

- One idea per change, with a commit message that says what changes and why.
- `cargo xtask precommit` passes: clippy for macOS and Windows, `cargo deny check` (licences,
  sources and advisories, when cargo-deny is installed) and every test. (`cargo xtask check` is the
  quick `cargo check` for while you work.)
- Only the files the change needs; formatting changes only in files the change touches.
- No code copied from elsewhere. If a file comes from another project, say where it comes from
  and under which licence, and expect to be asked whether it can be used on both sets of terms
  (permissive licences such as MIT and Apache-2.0 can; GPL code by others can't).

## Reporting a problem

Open an issue with what you did, what you expected and what happened instead. Security problems:
write to hello@lightair.app instead, not in a public issue.
