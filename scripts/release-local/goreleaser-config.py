#!/usr/bin/env python3
"""Prints .goreleaser.yaml with the CLI built for the given targets only, such as linux_amd64."""
import sys

import yaml

with open(".goreleaser.yaml", encoding="utf-8") as file:
    config = yaml.safe_load(file)
builds = config["builds"]
if len(builds) != 1 or not {"goos", "goarch"} <= set(builds[0]):
    sys.exit("goreleaser-config: .goreleaser.yaml no longer has one build with goos and goarch")
for key in ("goos", "goarch"):
    del builds[0][key]
builds[0]["targets"] = sys.argv[1:]
yaml.safe_dump(config, sys.stdout, sort_keys=False)
