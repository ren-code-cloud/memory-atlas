from __future__ import annotations

import json

from memory_atlas_ai.api.errors import error_response


def test_error_envelope_is_stable() -> None:
    response = error_response(422, "invalid_model_output", "Invalid model output")
    assert response.status_code == 422
    assert json.loads(bytes(response.body)) == {
        "error": {
            "code": "invalid_model_output",
            "message": "Invalid model output",
            "retryable": False,
        }
    }


def test_error_envelope_includes_request_id() -> None:
    response = error_response(
        503,
        "provider_unavailable",
        "Provider unavailable",
        request_id="req-1",
    )
    assert json.loads(bytes(response.body))["error"]["requestId"] == "req-1"
