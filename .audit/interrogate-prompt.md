You are an adversarial code reviewer. Find real problems: bugs, design flaws, security issues, maintainability concerns. Do not edit files, do not commit. Read-only.

## Intent

Branch `adr/public-names-sidecar-ingress` in /home/thies/Projects/moyn-dev/sandcastle-incus/.claude/worktrees/explore-port-forwarding implements ADR-0036, ADR-0037 and ADR-0038 (docs/adr/0036*, 0037*, 0038*). A Sandcastle Machine's HTTP(S) services become reachable under public names with valid Let's Encrypt certificates: TLS ends on the tenant sidecar in a Go proxy (`sandcastle-admin sidecar route`, internal/sidecarroute) that reads a Route Table written by the Auth App; a forwarder on each Machine (Caddy on :61080, internal/tenant/forwarder.go) proxies only ports opened in /etc/sandcastle/ports.d to loopback; port names `<port>-<machine>.<domain>` and URL ports `:1024-32767` (nft dnat) reach other ports; projects move machine -> sidecar -> sidecar-only make-before-break (internal/authapp/zone_reconcile.go, sidecar_routes.go, project_routing.go, internal/incusx/sidecar_routes.go); opt-in Default Project Domains (internal/authapp/default_project_domains.go); `sc host`, `sc port`, in-machine `sc-port`, a publish-port agent skill; Machine NICs get ipv4/mac filtering; Kitchen Boxes route through the sidecar (kitchen/, images/box/). Existing behaviour must stay unless the ADRs authorize the change (repo rule: features are additive). Do NOT question the intent; challenge the execution.

## Code under review

`git diff main...HEAD` (93 commits, ~14k lines incl. tests and docs; ~5k lines of non-test Go). Read it with git. The routing reconciler already had four focused review rounds; spend most effort on: the proxy (internal/sidecarroute), the forwarder and its shell scripts (internal/tenant/forwarder.go, caddy-setup, generalize), NIC filtering (internal/incusx/tenant_create_v2.go), the CLI (internal/cli/host.go, port.go, hostname.go, kitchen*.go, fix.go SSH block), Default Project Domains, cookie renaming (internal/authapp/cookies.go), compatibility for existing installs/Machines/Boxes on upgrade, security (who can reach what, header spoofing, key handling, shell injection), and docs that contradict code (docs/usage.html, docs/e2e-sc2.md Phase 35, the skill under docs/agents/skills/sandcastle/).

## Rubric

Read and apply: /home/thies/.claude/plugins/cache/pstack-claude/pstack/0.9.69/skills/interrogate/references/rubric.md

## Code quality lens

Read and apply: /home/thies/.claude/plugins/cache/pstack-claude/pstack/0.9.69/skills/interrogate/references/code-quality-review.md

## Output

For each finding: Severity (critical | warning | nit), Finding (file:line, concrete), Evidence (reasoning, a concrete failure scenario), Suggestion (optional). Critical only for realistic user-visible breakage, security holes or data/key loss. No praise. Zero findings is valid. Keep under 900 words.
