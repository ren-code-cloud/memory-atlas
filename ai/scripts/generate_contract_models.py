from __future__ import annotations

import subprocess
import sys
from pathlib import Path

AI_ROOT = Path(__file__).resolve().parents[1]
REPO_ROOT = AI_ROOT.parent
CONTRACT_PATH = REPO_ROOT / "contracts" / "ai.openapi.yaml"
OUTPUT_PATH = AI_ROOT / "src" / "memory_atlas_ai" / "schemas" / "ai_contract.py"


def main() -> None:
    OUTPUT_PATH.parent.mkdir(parents=True, exist_ok=True)
    subprocess.run(
        [
            sys.executable,
            "-m",
            "datamodel_code_generator",
            "--input",
            str(CONTRACT_PATH),
            "--input-file-type",
            "openapi",
            "--openapi-scopes",
            "schemas",
            "--output",
            str(OUTPUT_PATH),
            "--output-model-type",
            "pydantic_v2.BaseModel",
            "--target-python-version",
            "3.12",
            "--use-standard-collections",
            "--use-union-operator",
            "--use-annotated",
            "--field-constraints",
            "--enum-field-as-literal",
            "all",
            "--use-schema-description",
            "--disable-timestamp",
            "--collapse-root-models",
            "--formatters",
            "ruff-check",
            "ruff-format",
        ],
        check=True,
    )
    subprocess.run(
        [sys.executable, "-m", "ruff", "format", str(OUTPUT_PATH)],
        check=True,
    )


if __name__ == "__main__":
    main()
