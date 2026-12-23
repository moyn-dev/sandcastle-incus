#!/usr/bin/env python3
"""Runs the `run:` steps of one job of .github/workflows/ci.yml, inside the toolchain container.

ci.yml stays the only copy of the checks. This refuses anything it cannot run as GitHub would: an
action, key or `${{ }}` expression it does not know, and a setup step below that ci.yml lost.
"""
import os
import subprocess
import sys
import time

import yaml

# What the toolchain image and the runner's checkout already did.
REPLACED_ACTIONS = {"actions/checkout", "actions/setup-go", "actions/setup-node", "Swatinem/rust-cache"}
REPLACED_STEPS = {
    "safe-e2e": {"Install the Incus client"},
    "kitchen": {"Set up Rust (kitchen/rust-toolchain.toml)"},
}
# Decides on GitHub whether `kitchen` runs. Here it always runs.
IGNORED_JOBS = {"kitchen-changes"}
WORKFLOW_KEYS = {"name", True, "permissions", "jobs"}  # YAML 1.1 reads the key `on` as True
JOB_KEYS = {"name", "needs", "if", "runs-on", "env", "steps"}
STEP_KEYS = {"name", "run", "working-directory", "env"}


def refuse(message):
    sys.exit(f"ci-job: {message}; teach scripts/release-local/ci-job.py about it")


def only(keys, known, where):
    if unknown := set(keys) - known:
        refuse(f"{where} has unknown keys {sorted(map(str, unknown))}")


def plan(workflow, job_name):
    only(workflow, WORKFLOW_KEYS, "ci.yml")
    known_jobs = set(REPLACED_STEPS) | IGNORED_JOBS
    if set(workflow["jobs"]) != known_jobs:
        refuse(f"ci.yml has the jobs {sorted(workflow['jobs'])}, not {sorted(known_jobs)}")
    job = workflow["jobs"][job_name]
    only(job, JOB_KEYS, f"job {job_name}")

    steps, replaced = [], set()
    for step in job["steps"]:
        name = step.get("name") or step.get("uses") or "unnamed"
        if "uses" in step:
            if step["uses"].split("@")[0] not in REPLACED_ACTIONS:
                refuse(f"step '{name}' uses the unknown action {step['uses']}")
        elif name in REPLACED_STEPS[job_name]:
            replaced.add(name)
        else:
            only(step, STEP_KEYS, f"step '{name}'")
            if "${{" in str(step):
                refuse(f"step '{name}' has a GitHub expression")
            steps.append((name, step))
    if missing := REPLACED_STEPS[job_name] - replaced:
        refuse(f"job {job_name} no longer has the setup steps {sorted(missing)}")
    return job.get("env", {}), steps


def main():
    job_name = sys.argv[1]
    with open(".github/workflows/ci.yml", encoding="utf-8") as file:
        job_env, steps = plan(yaml.safe_load(file), job_name)
    for name, step in steps:
        print(f"\n=== {job_name}: {name}", flush=True)
        env = {**os.environ, "CI": "true", **{k: str(v) for k, v in {**job_env, **step.get("env", {})}.items()}}
        started = time.monotonic()
        # GitHub's default shell for a step without `shell:`.
        code = subprocess.run(["bash", "-e", "-c", step["run"]], env=env, cwd=step.get("working-directory")).returncode
        status = "failed" if code else "ok"
        print(f'release-local step="{job_name}/{name}" seconds={time.monotonic() - started:.1f} status={status}', flush=True)
        if code:
            sys.exit(code)


main()
