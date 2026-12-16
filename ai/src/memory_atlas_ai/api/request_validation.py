from __future__ import annotations

from ..limits import MAX_TOTAL_CONTENT
from ..schemas.ai_contract import SessionUnderstandingRequest


class RequestBudgetExceeded(Exception):
    pass


class RequestOrderInvalid(Exception):
    pass


def validate_understanding_request(request: SessionUnderstandingRequest) -> None:
    total_content = sum(len(record.content) for record in request.records)
    if total_content > MAX_TOTAL_CONTENT:
        raise RequestBudgetExceeded

    previous_sequence = -1
    for record in request.records:
        if record.sequence <= previous_sequence:
            raise RequestOrderInvalid
        previous_sequence = record.sequence
