from __future__ import annotations

import re
from collections.abc import Sequence

from ..schemas.ai_contract import SessionRecord

REDACTED = "[REDACTED]"

_PATTERNS = (
    re.compile(r"(?i)\bBearer\s+[A-Za-z0-9._~+/=-]{8,}"),
    re.compile(
        r"(?i)\b(?:api[_-]?key|token|secret|password|passwd|authorization)"
        r"\b\s*[:=]\s*['\"]?[^\s'\"]{8,}"
    ),
    re.compile(r"\bAKIA[0-9A-Z]{16}\b"),
    re.compile(r"\bgh[pousr]_[A-Za-z0-9]{20,}\b"),
    re.compile(r"\beyJ[A-Za-z0-9_-]{10,}\.[A-Za-z0-9_-]{10,}\.[A-Za-z0-9_-]{10,}\b"),
    re.compile(r"\bsk-[A-Za-z0-9]{20,}\b"),
)


def redact_text(value: str) -> tuple[str, bool]:
    redacted = value
    changed = False
    for pattern in _PATTERNS:
        redacted, replacements = pattern.subn(REDACTED, redacted)
        if replacements:
            changed = True
    return redacted, changed


def redact_records(records: Sequence[SessionRecord]) -> tuple[list[SessionRecord], bool]:
    redacted_records: list[SessionRecord] = []
    changed = False
    for record in records:
        content, record_changed = redact_text(record.content)
        if record_changed:
            changed = True
            redacted_records.append(record.model_copy(update={"content": content}))
        else:
            redacted_records.append(record)
    return redacted_records, changed
