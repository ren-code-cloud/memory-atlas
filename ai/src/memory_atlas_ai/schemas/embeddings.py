from __future__ import annotations

from typing import Annotated

from pydantic import BaseModel, ConfigDict, Field

_MAX_INPUTS = 32
_MAX_INPUT_CHARS = 8000


class EmbeddingsRequest(BaseModel):
    model_config = ConfigDict(extra="forbid")

    inputs: Annotated[
        list[Annotated[str, Field(min_length=1, max_length=_MAX_INPUT_CHARS)]],
        Field(
            description="Plain texts to embed with the configured local model.",
            min_length=1,
            max_length=_MAX_INPUTS,
        ),
    ]


class EmbeddingsResponse(BaseModel):
    model_config = ConfigDict(extra="forbid")

    model: Annotated[str, Field(min_length=1, max_length=200)]
    dimensions: Annotated[int, Field(ge=1)]
    vectors: list[list[float]]
    durationMs: Annotated[int, Field(ge=0)]
