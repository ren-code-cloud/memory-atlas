from __future__ import annotations


class ProviderError(Exception):
    pass


class ProviderTimeout(ProviderError):
    pass


class ProviderUnavailable(ProviderError):
    pass


class ProviderRateLimited(ProviderError):
    pass


class ProviderMalformedOutput(ProviderError):
    pass
