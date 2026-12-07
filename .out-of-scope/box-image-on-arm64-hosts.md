# The Kitchen's Box image on arm64 hosts

The Box image is built and pinned for `linux-x64` hosts only. The pins in
`images/box/mise.lock` lock `linux-x64` and `macos-arm64`, as kitchen-setup did.
There is no `linux-arm64` entry, so a Box image cannot be built with pinned
tools on an arm64 Incus host.

## Why this is out of scope

A pin is a promise that a named build of a tool works in the Box. Nobody can
keep that promise for a platform no Sandcastle host runs. Every install is
x86-64, so a `linux-arm64` entry would be written by `image:box:update` and then
never built, never booted and never used by an agent. Each tool in the Box
(Claude Code, Codex, `gh`, T3 Code and the rest) ships its own arm64 build with
its own gaps, and the first arm64 host would find them whether the lock had an
entry or not.

The `sc` CLI is different. It is cross-compiled for `linux-arm64` and
`darwin-arm64` because laptops of both kinds run it today.

This is a statement about scope, not about arm64. The day a Sandcastle host runs
arm64, the request is in scope: add `linux-arm64` to `image:box:update`, build
the image on that host, and run the Box image phase of `docs/e2e-sc2.md` there.

## Prior requests

- #327: "Kitchen: the Box image pins have no linux-arm64 entry"
