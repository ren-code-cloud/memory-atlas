from __future__ import annotations

import json
from datetime import UTC, datetime

import pytest

from memory_atlas_ai.limits import MAX_PROVIDER_OUTPUT_CHARS
from memory_atlas_ai.llm.errors import ProviderMalformedOutput
from memory_atlas_ai.nodes.redact import redact_records, redact_text
from memory_atlas_ai.nodes.validate import validate_provider_topics
from memory_atlas_ai.schemas.ai_contract import SessionRecord


def make_record(content: str) -> SessionRecord:
    return SessionRecord(
        recordId="rec-1",
        sequence=0,
        author="human",
        content=content,
        occurredAt=datetime(2026, 10, 26, 10, 0, tzinfo=UTC),
    )


def make_topic(**overrides: object) -> dict[str, object]:
    topic: dict[str, object] = {
        "title": "Bounded workflow",
        "summary": "A bounded workflow was implemented.",
        "knowledge": {
            "topicType": "implementation",
            "intent": {
                "statement": "A bounded workflow was implemented.",
                "epistemicStatus": "inference",
                "evidenceRecordIds": ["rec-1"],
            },
            "context": [
                {
                    "statement": "A bounded workflow was implemented.",
                    "epistemicStatus": "fact",
                    "evidenceRecordIds": ["rec-1"],
                }
            ],
            "requirements": [],
            "constraints": [],
            "investigation": [],
            "findings": [
                {
                    "statement": "A bounded workflow was implemented.",
                    "epistemicStatus": "fact",
                    "evidenceRecordIds": ["rec-1"],
                }
            ],
            "optionsConsidered": [],
            "decisions": [],
            "implementation": [],
            "validation": [],
            "outcomes": [],
            "lessons": [],
            "reusableKnowledge": [],
            "unresolved": [],
        },
        "supportingRecordIds": ["rec-1"],
        "confidence": 0.5,
    }
    topic.update(overrides)
    return topic


def make_topics_json(*topics: object) -> str:
    return json.dumps({"topics": list(topics)})


def test_redact_text_replaces_bearer_token() -> None:
    redacted, changed = redact_text("Authorization: Bearer supersecrettoken12345")
    assert changed is True
    assert "supersecrettoken" not in redacted
    assert "[REDACTED]" in redacted


def test_redact_text_leaves_safe_content() -> None:
    redacted, changed = redact_text("We discussed a bounded workflow.")
    assert changed is False
    assert redacted == "We discussed a bounded workflow."


def test_redact_records_preserves_original_and_copies_changed_record() -> None:
    records = [make_record("safe content"), make_record("token=supersecret123")]
    redacted, changed = redact_records(records)
    assert changed is True
    assert redacted[0] is records[0]
    assert redacted[1] is not records[1]
    assert "supersecret" not in redacted[1].content
    assert "supersecret" in records[1].content


def test_validate_rejects_invalid_json() -> None:
    with pytest.raises(ProviderMalformedOutput):
        validate_provider_topics("not-json", {"rec-1"})


def test_validate_rejects_oversized_provider_output() -> None:
    with pytest.raises(ProviderMalformedOutput):
        validate_provider_topics("x" * (MAX_PROVIDER_OUTPUT_CHARS + 1), {"rec-1"})


def test_validate_rejects_non_object_payload() -> None:
    with pytest.raises(ProviderMalformedOutput):
        validate_provider_topics("[]", {"rec-1"})


def test_validate_rejects_missing_topics_array() -> None:
    with pytest.raises(ProviderMalformedOutput):
        validate_provider_topics("{}", {"rec-1"})


def test_validate_drops_non_object_topic() -> None:
    topics, warnings = validate_provider_topics(
        make_topics_json("not-a-topic"),
        {"rec-1"},
    )
    assert topics == []
    assert warnings[0].code == "candidate_dropped"


def test_validate_drops_unknown_evidence() -> None:
    topics, warnings = validate_provider_topics(
        make_topics_json(make_topic(supportingRecordIds=["missing"])),
        {"rec-1"},
    )
    assert topics == []
    assert warnings[0].code == "candidate_dropped"


def test_validate_drops_duplicate_evidence() -> None:
    topics, warnings = validate_provider_topics(
        make_topics_json(make_topic(supportingRecordIds=["rec-1", "rec-1"])),
        {"rec-1"},
    )
    assert topics == []
    assert warnings[0].code == "candidate_dropped"


def test_validate_drops_missing_evidence() -> None:
    topic = make_topic()
    del topic["supportingRecordIds"]
    topics, warnings = validate_provider_topics(make_topics_json(topic), {"rec-1"})
    assert topics == []
    assert warnings[0].code == "candidate_dropped"


def test_validate_drops_extra_authority_fields() -> None:
    topics, warnings = validate_provider_topics(
        make_topics_json(make_topic(status="approved")),
        {"rec-1"},
    )
    assert topics == []
    assert warnings[0].code == "candidate_dropped"


def test_validate_preserves_valid_topic() -> None:
    topics, warnings = validate_provider_topics(
        make_topics_json(make_topic()),
        {"rec-1"},
    )
    assert len(topics) == 1
    assert topics[0].supportingRecordIds[0].root == "rec-1"
    assert warnings == []


def test_validate_applies_topic_limit() -> None:
    provider_topics = [
        make_topic(title=f"Topic {index}", summary=f"Summary {index}") for index in range(51)
    ]
    topics, warnings = validate_provider_topics(
        make_topics_json(*provider_topics),
        {"rec-1"},
    )
    assert len(topics) == 50
    assert warnings[0].code == "topic_limit_applied"
