from __future__ import annotations

import logging
import time
from dataclasses import dataclass

from ..config import RoutingMode, Settings
from .errors import (
    ProviderMalformedOutput,
    ProviderTimeout,
    ProviderUnavailable,
)
from .openai_compatible import (
    CloudProviderConfig,
    OpenAICompatibleProvider,
    resolve_cloud_base_url,
)
from .provider import (
    ProviderDraft,
    ProviderIdentity,
    ProviderRequest,
    UnderstandingProvider,
    build_provider,
)

logger = logging.getLogger(__name__)

# Fallback eligibility is a fixed, documented policy (not config) so it
# cannot drift into silent cloud escalation:
# - ProviderUnavailable from local (no model, connection loss, 5xx) is the
#   only cloud-eligible failure, and only when explicitly permitted.
# - Malformed model output gets one bounded local retry, never cloud.
# - Timeout, rate-limit, invalid request, and auth failures never trigger
#   cloud fallback.
_LOCAL_MALFORMED_RETRIES = 1
_MIN_CLOUD_BUDGET_SECONDS = 1.0


@dataclass(frozen=True, slots=True)
class RoutingDecision:
    mode: RoutingMode
    provider: str
    model: str | None
    source: str  # "local" | "local-retry" | "cloud" | "cloud-only"
    reason: str


class RoutedProvider:
    """Routing-mode-aware UnderstandingProvider.

    The intelligence pipeline (LangGraph nodes) keeps depending only on the
    provider Protocol; this class owns provider selection, fallback policy,
    and the privacy decision of whether session data may leave the machine.
    It never invents identifiers and never persists anything.
    """

    def __init__(
        self,
        *,
        mode: RoutingMode,
        local: UnderstandingProvider,
        cloud: OpenAICompatibleProvider | None = None,
        cloud_permitted: bool = False,
        timeout_ms: int = 30_000,
    ) -> None:
        self._mode = mode
        self._local = local
        self._cloud = cloud
        self._cloud_permitted = cloud_permitted and cloud is not None
        self._timeout_ms = timeout_ms
        self._last_provider: ProviderIdentity | None = None
        self._last_decision: RoutingDecision | None = None

    @property
    def identity(self) -> ProviderIdentity:
        if self._last_provider is not None:
            return self._last_provider
        if self._mode == "cloud" and self._cloud is not None:
            return self._cloud.identity
        return self._local.identity

    @property
    def ready(self) -> bool:
        if self._mode == "cloud":
            return self._cloud is not None and self._cloud.ready
        if self._mode == "hybrid":
            if self._local.ready:
                return True
            return self._cloud_permitted and self._cloud is not None and self._cloud.ready
        return self._local.ready

    @property
    def last_decision(self) -> RoutingDecision | None:
        return self._last_decision

    async def propose(self, request: ProviderRequest) -> ProviderDraft:
        started = time.perf_counter()
        if self._mode == "cloud":
            return await self._propose_cloud(request, started, "cloud-only")
        if self._mode == "local":
            draft = await self._local.propose(request)
            self._record(request, self._local.identity, "local", "routing mode is local")
            return draft
        return await self._propose_hybrid(request, started)

    async def _propose_hybrid(self, request: ProviderRequest, started: float) -> ProviderDraft:
        try:
            draft = await self._local.propose(request)
            self._record(request, self._local.identity, "local", "local provider succeeded")
            return draft
        except ProviderMalformedOutput as exc:
            logger.warning("router_local_malformed request_id=%s", request.request_id)
            last_error: Exception = exc
            for _ in range(_LOCAL_MALFORMED_RETRIES):
                try:
                    draft = await self._local.propose(request)
                    self._record(
                        request, self._local.identity, "local-retry", "local retry succeeded"
                    )
                    return draft
                except ProviderMalformedOutput as retry_exc:
                    last_error = retry_exc
            raise last_error from None
        except ProviderUnavailable:
            logger.warning("router_local_unavailable request_id=%s", request.request_id)
            if not self._cloud_permitted or self._cloud is None:
                raise
            logger.info(
                "cloud_fallback request_id=%s reason=%s",
                request.request_id,
                "local provider unavailable and cloud fallback explicitly permitted",
            )
            return await self._propose_cloud(request, started, "cloud")

    async def _propose_cloud(
        self, request: ProviderRequest, started: float, source: str
    ) -> ProviderDraft:
        assert self._cloud is not None
        elapsed = time.perf_counter() - started
        remaining_ms = int(self._timeout_ms - elapsed * 1000)
        if remaining_ms < _MIN_CLOUD_BUDGET_SECONDS * 1000:
            raise ProviderTimeout("no time budget remains for cloud inference")
        cloud_attempt = self._cloud.with_timeout(min(self._cloud.timeout_ms, remaining_ms))
        try:
            draft = await cloud_attempt.propose(request)
        finally:
            self._cloud._ready = cloud_attempt.ready
        self._record(
            request,
            self._cloud.identity,
            source,
            "cloud fallback completed inference after local provider unavailable"
            if source == "cloud"
            else "routing mode is cloud",
        )
        return draft

    def _record(
        self,
        request: ProviderRequest,
        identity: ProviderIdentity,
        source: str,
        reason: str,
    ) -> None:
        self._last_provider = identity
        self._last_decision = RoutingDecision(
            mode=self._mode,
            provider=identity.name,
            model=identity.model,
            source=source,
            reason=reason,
        )
        logger.info(
            "route_selected request_id=%s mode=%s provider=%s model=%s source=%s",
            request.request_id,
            self._mode,
            identity.name,
            identity.model or "unknown",
            source,
        )


def build_router(settings: Settings) -> RoutedProvider:
    """Build the routed provider from application settings.

    Local mode never constructs a cloud client. Cloud mode and
    hybrid-with-fallback require complete cloud configuration (enforced at
    Settings validation); anything else raises instead of guessing.
    """

    local = build_provider(settings.provider, settings)
    cloud: OpenAICompatibleProvider | None = None
    cloud_permitted = False
    if settings.routing_mode == "cloud" or (
        settings.routing_mode == "hybrid" and settings.cloud_fallback_enabled
    ):
        if not settings.cloud_provider or not settings.cloud_model:
            raise ValueError("cloud routing requires AI_CLOUD_PROVIDER and AI_CLOUD_MODEL")
        if not settings.cloud_api_key.get_secret_value():
            raise ValueError("cloud routing requires AI_CLOUD_API_KEY")
        cloud = OpenAICompatibleProvider(
            CloudProviderConfig(
                provider=settings.cloud_provider,
                model=settings.cloud_model,
                base_url=resolve_cloud_base_url(settings.cloud_provider, settings.cloud_base_url),
                api_key=settings.cloud_api_key,
                timeout_ms=settings.request_timeout_ms,
            )
        )
        cloud_permitted = True
    if settings.routing_mode == "hybrid" and not cloud_permitted:
        logger.info("router_hybrid_local_only reason=cloud_fallback_not_enabled")
    return RoutedProvider(
        mode=settings.routing_mode,
        local=local,
        cloud=cloud,
        cloud_permitted=cloud_permitted,
        timeout_ms=settings.request_timeout_ms,
    )


__all__ = ["RoutedProvider", "RoutingDecision", "build_router"]
