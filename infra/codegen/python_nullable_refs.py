#!/usr/bin/env python3
"""Rewrite OpenAPI 3.0 nullable allOf references for openapi-python-client.

openapi-python-client 0.29.0 ignores `nullable` beside `allOf`, so a required
nullable reference is generated as non-null. The canonical spec uses
`nullable: true` with `allOf: [$ref]` for `AuditReport.gate`.
Python generation reads a transformed copy where that form becomes
`nullable: true` plus `oneOf: [$ref]`, which the generator decodes as null.
Ask and dashboard widget fields use an explicit null `oneOf` branch instead,
so this rewrite does not apply to them.
"""
import json
import sys


def rewrite(node):
    if isinstance(node, dict):
        allof = node.get("allOf")
        if (
            node.get("nullable") is True
            and isinstance(allof, list)
            and len(allof) == 1
            and isinstance(allof[0], dict)
            and "$ref" in allof[0]
        ):
            node["oneOf"] = [allof[0]]
            del node["allOf"]
            node.pop("type", None)
        for value in node.values():
            rewrite(value)
    elif isinstance(node, list):
        for value in node:
            rewrite(value)


def main():
    source, dest = sys.argv[1], sys.argv[2]
    spec = json.load(open(source))
    rewrite(spec)
    with open(dest, "w") as handle:
        json.dump(spec, handle)
        handle.write("\n")


if __name__ == "__main__":
    main()
