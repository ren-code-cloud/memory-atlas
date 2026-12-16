from __future__ import annotations


class RetrievalError(Exception):
    """Base error for failed canonical-memory retrieval."""


class RetrievalConfigurationError(RetrievalError):
    """Retrieval is misconfigured or used while disabled."""


class RetrievalIdentityError(RetrievalError):
    """A required exact canonical project identity is absent or invalid."""


class RetrievalRequestError(RetrievalError):
    """The retrieval request was rejected as invalid by the Rust boundary."""


class RetrievalUnknownProjectError(RetrievalError):
    """The requested canonical project does not exist."""


class RetrievalAuthenticationError(RetrievalError):
    """The Rust boundary rejected the retrieval credentials."""


class RetrievalTimeoutError(RetrievalError):
    """The Rust retrieval request timed out."""


class RetrievalUnavailableError(RetrievalError):
    """The Rust retrieval service could not be reached or was unavailable."""


class RetrievalRateLimitedError(RetrievalError):
    """The Rust retrieval service rate limited the request."""


class RetrievalMalformedResponseError(RetrievalError):
    """Rust returned a response that could not be validated."""


class RetrievalResponseTooLargeError(RetrievalError):
    """The Rust response exceeded the configured response-size limit."""


class RetrievalInfrastructureError(RetrievalError):
    """Rust reported an unexpected server or infrastructure failure."""
