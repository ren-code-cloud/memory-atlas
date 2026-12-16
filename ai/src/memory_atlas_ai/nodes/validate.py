from __future__ import annotations

import json
from collections.abc import Iterable
from typing import cast

from pydantic import ValidationError

from ..limits import MAX_PROVIDER_OUTPUT_CHARS, MAX_TOPICS
from ..llm.errors import ProviderMalformedOutput
from ..schemas.ai_contract import TopicProposal, UnderstandingWarning


def validate_provider_topics(
    raw_json: str,
    valid_record_ids: set[str],
    warnings: Iterable[UnderstandingWarning] = (),
) -> tuple[list[TopicProposal], list[UnderstandingWarning]]:
    if len(raw_json) > MAX_PROVIDER_OUTPUT_CHARS:
        raise ProviderMalformedOutput("provider output is too large")

    try:
        payload: object = json.loads(raw_json)
    except (json.JSONDecodeError, TypeError) as exc:
        raise ProviderMalformedOutput("provider output is not valid JSON") from exc

    if not isinstance(payload, dict):
        raise ProviderMalformedOutput("provider output must be an object")

    raw_topics = cast(dict[str, object], payload).get("topics")
    if not isinstance(raw_topics, list):
        raise ProviderMalformedOutput("provider output must contain a topics array")

    result_warnings = list(warnings)
    topics: list[TopicProposal] = []
    dropped = 0
    topic_limit_applied = len(raw_topics) > MAX_TOPICS

    for item in raw_topics[:MAX_TOPICS]:
        if not isinstance(item, dict):
            dropped += 1
            continue

        topic_payload = cast(dict[str, object], item)
        raw_ids = topic_payload.get("supportingRecordIds")
        if not isinstance(raw_ids, list) or not raw_ids:
            dropped += 1
            continue
        if not all(isinstance(value, str) for value in raw_ids):
            dropped += 1
            continue

        record_ids = cast(list[str], raw_ids)
        if len(set(record_ids)) != len(record_ids):
            dropped += 1
            continue
        if any(record_id not in valid_record_ids for record_id in record_ids):
            dropped += 1
            continue

        try:
            topic = TopicProposal.model_validate(topic_payload)
        except ValidationError:
            dropped += 1
            continue

        knowledge_ids = _knowledge_evidence_ids(topic.knowledge)
        if not knowledge_ids.issubset(set(record_ids)):
            dropped += 1
            continue

        topics.append(topic)

    if topic_limit_applied:
        result_warnings.append(
            UnderstandingWarning(
                code="topic_limit_applied",
                message="Topic limit applied.",
            )
        )

    if dropped:
        result_warnings.append(
            UnderstandingWarning(
                code="candidate_dropped",
                message=f"{dropped} candidate(s) dropped.",
            )
        )

    return topics, result_warnings


def _knowledge_evidence_ids(knowledge: object) -> set[str]:
    ids: set[str] = set()
    claim_fields = (
        "intent",
        "problem",
        "rootCause",
        "context",
        "requirements",
        "constraints",
        "investigation",
        "findings",
        "implementation",
        "validation",
        "lessons",
        "reusableKnowledge",
        "unresolved",
    )
    for field in claim_fields:
        value = getattr(knowledge, field, None)
        if value is None:
            continue
        if isinstance(value, list):
            for item in value:
                ids.update(
                    getattr(entry, "root", entry)
                    for entry in getattr(item, "evidenceRecordIds", [])
                )
        else:
            ids.update(
                getattr(entry, "root", entry) for entry in getattr(value, "evidenceRecordIds", [])
            )
    for option in getattr(knowledge, "optionsConsidered", []):
        ids.update(
            getattr(entry, "root", entry) for entry in getattr(option, "evidenceRecordIds", [])
        )
    for decision in getattr(knowledge, "decisions", []):
        ids.update(
            getattr(entry, "root", entry) for entry in getattr(decision, "evidenceRecordIds", [])
        )
    for outcome in getattr(knowledge, "outcomes", []):
        ids.update(
            getattr(entry, "root", entry) for entry in getattr(outcome, "evidenceRecordIds", [])
        )
    return ids
