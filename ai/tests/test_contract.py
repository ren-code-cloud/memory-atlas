from __future__ import annotations

from pathlib import Path
from typing import Any

import pytest
import yaml
from openapi_spec_validator import validate
from pydantic import ValidationError

from memory_atlas_ai.limits import MAX_TOPICS, MAX_TOTAL_CONTENT
from memory_atlas_ai.schemas.ai_contract import (
    SessionContext,
    SessionUnderstandingResponse,
    TopicProposal,
)

CONTRACT_PATH = Path(__file__).resolve().parents[2] / "contracts" / "ai.openapi.yaml"


def load_contract() -> dict[str, Any]:
    document = yaml.safe_load(CONTRACT_PATH.read_text(encoding="utf-8"))
    assert isinstance(document, dict)
    return document


def test_contract_is_valid_openapi() -> None:
    validate(load_contract())


def test_contract_version_and_paths() -> None:
    document = load_contract()
    assert document["openapi"] == "3.0.3"
    assert document["info"]["version"] == "0.4.0"
    assert document["info"]["x-contract-status"] == "approved"
    assert document["info"]["x-authority"] == "proposal-only"
    assert document["info"]["x-canonical-writes"] == "none"
    assert set(document["paths"]) == {
        "/v1/session-understanding/proposals",
        "/healthz",
        "/readyz",
    }


def test_contract_documents_bounded_project_scoped_retrieval() -> None:
    document = load_contract()
    info = document["info"]
    description = " ".join(info["description"].split())
    assert info["version"] == "0.4.0"
    assert info["x-retrieval"] == "bounded-project-scoped-reference-only"
    assert info["x-database-access"] == "none"
    assert "may request bounded" in description
    assert "exact-project" in description
    assert "untrusted reference context" in description
    assert "disabled by default" in description
    assert "Rust core remains authoritative" in description


def test_contract_deferred_features_exclude_retrieval() -> None:
    document = load_contract()
    deferred = document["info"]["x-deferred"]
    assert "retrieval" not in deferred
    assert set(deferred.split(", ")) == {
        "embeddings",
        "real-provider",
        "full-knowledge-artifact",
        "service-lifecycle",
    }


def test_contract_request_and_response_schema_shapes_are_unchanged() -> None:
    schemas = load_contract()["components"]["schemas"]
    request = schemas["SessionUnderstandingRequest"]
    response = schemas["SessionUnderstandingResponse"]
    session = schemas["SessionContext"]
    assert request["additionalProperties"] is False
    assert request["required"] == ["requestId", "session", "records"]
    assert set(request["properties"]) == {"requestId", "session", "records"}
    assert response["additionalProperties"] is False
    assert response["required"] == ["requestId", "sessionId", "topics", "meta"]
    assert set(response["properties"]) == {
        "requestId",
        "sessionId",
        "topics",
        "meta",
        "warnings",
    }
    assert session["additionalProperties"] is False
    assert session["required"] == ["sessionId", "title", "startedAt"]
    assert set(session["properties"]) == {
        "sessionId",
        "title",
        "startedAt",
        "projectId",
    }


def test_session_context_project_identity_metadata() -> None:
    schema = load_contract()["components"]["schemas"]["SessionContext"]
    project_id = schema["properties"]["projectId"]
    assert schema["additionalProperties"] is False
    assert "projectId" not in schema["required"]
    assert project_id["type"] == "string"
    assert "format" not in project_id
    assert project_id["pattern"].endswith("$")
    assert project_id["nullable"] is True
    assert "not authorization" in project_id["description"]
    assert "neither omission nor null authorizes" in project_id["description"]


def test_session_context_accepts_uuid_null_and_omitted_project_id() -> None:
    valid_uuid = "0190c0e0-0000-7000-8000-00000000000a"
    with_uuid = SessionContext.model_validate(
        {
            "sessionId": "session-1",
            "title": "Title",
            "startedAt": "2026-10-27T00:00:00Z",
            "projectId": valid_uuid,
        }
    )
    assert str(with_uuid.projectId) == valid_uuid

    with_null = SessionContext.model_validate(
        {
            "sessionId": "session-1",
            "title": "Title",
            "startedAt": "2026-10-27T00:00:00Z",
            "projectId": None,
        }
    )
    assert with_null.projectId is None

    omitted = SessionContext.model_validate(
        {
            "sessionId": "session-1",
            "title": "Title",
            "startedAt": "2026-10-27T00:00:00Z",
        }
    )
    assert omitted.projectId is None


def test_session_context_rejects_malformed_project_id() -> None:
    with pytest.raises(ValidationError):
        SessionContext.model_validate(
            {
                "sessionId": "session-1",
                "title": "Title",
                "startedAt": "2026-10-27T00:00:00Z",
                "projectId": "not-a-uuid",
            }
        )


def test_session_context_rejects_unknown_identity_fields() -> None:
    with pytest.raises(ValidationError):
        SessionContext.model_validate(
            {
                "sessionId": "session-1",
                "title": "Title",
                "startedAt": "2026-10-27T00:00:00Z",
                "projectId": "0190c0e0-0000-7000-8000-00000000000a",
                "repositoryPath": "/not/a/project/identity",
            }
        )


def test_analysis_operation_is_authenticated() -> None:
    document = load_contract()
    operation = document["paths"]["/v1/session-understanding/proposals"]["post"]
    assert operation["operationId"] == "proposeSessionTopics"
    assert document["security"] == [{"bearerAuth": []}]


def test_topic_proposal_excludes_authority_fields() -> None:
    document = load_contract()
    topic = document["components"]["schemas"]["TopicProposal"]
    assert "knowledge" in topic["properties"]
    assert "status" not in topic["properties"]
    assert "rejections" not in topic["properties"]
    assert "supportingRecordIds" in topic["required"]
    assert topic["additionalProperties"] is False


def test_worker_limits_match_contract() -> None:
    document = load_contract()
    response_topics = document["components"]["schemas"]["SessionUnderstandingResponse"][
        "properties"
    ]["topics"]
    request_description = document["components"]["schemas"]["SessionUnderstandingRequest"][
        "properties"
    ]["records"]["description"]
    assert response_topics["maxItems"] == MAX_TOPICS
    assert MAX_TOTAL_CONTENT == 200_000
    assert "200,000" in request_description


def test_generated_topic_requires_provenance() -> None:
    with pytest.raises(ValidationError):
        TopicProposal.model_validate(
            {
                "title": "Topic",
                "summary": "Summary",
                "supportingRecordIds": [],
            }
        )


def test_generated_topic_forbids_authority_fields() -> None:
    with pytest.raises(ValidationError):
        TopicProposal.model_validate(
            {
                "title": "Topic",
                "summary": "Summary",
                "supportingRecordIds": ["rec-1"],
                "status": "approved",
            }
        )


def test_generated_response_excludes_authority_fields() -> None:
    fields = set(SessionUnderstandingResponse.model_fields)
    assert "knowledge" not in fields
    assert "status" not in fields
    assert "rejections" not in fields
    assert "approval" not in fields
    assert "retrieval" not in fields
