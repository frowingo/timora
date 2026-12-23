# 1. Build the interface with GPUI Kit

Date: 2026-12-23. Status: accepted.

**Decision.** Use GPUI through `gpui-kit`, pinned to an exact version.

**Why.** Native rendering without a browser engine. The kit already has the
hard parts of a database client: a virtualised table, a tree, a code editor
with SQL highlighting, and resizable panels.

**Cost.** GPUI Kit changes quickly. An upgrade is its own change: update the
version, replace the vendored skills in `.claude/skills`, and test the app.

**Revisit if** the kit is abandoned or blocks a needed platform.
