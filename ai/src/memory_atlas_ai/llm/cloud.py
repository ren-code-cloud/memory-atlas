from __future__ import annotations

from dataclasses import dataclass

from pydantic import SecretStr

from .errors import ProviderUnavailable


@dataclass(frozen=True, slots=True)
class CloudFallbackConfig:
    enabled: bool = False
    provider: str | None = None
    model: str | None = None
    api_key: SecretStr | None = None
    base_url: str | None = None

    @property
    def configured(self) -> bool:
        return bool(self.enabled and self.provider and self.model)


def cloud_unavailable_error(config: CloudFallbackConfig, *, reason: str) -> ProviderUnavailable:
    """Build the controlled error for exhausted local options.

    Cloud inference is never engaged silently: when disabled the error says
    so, and when enabled but unimplemented the error says that instead of
    attempting a call no implementation backs.
    """
    if config.enabled and not config.configured:
        return ProviderUnavailable(
            "Cloud fallback is enabled but AI_CLOUD_PROVIDER or AI_CLOUD_MODEL "
            f"is missing ({reason}). Refusing to guess a cloud target."
        )
    if config.configured:
        return ProviderUnavailable(
            f"No suitable local Ollama model is available ({reason}). Cloud fallback "
            f"is enabled for {config.provider}/{config.model}, but no cloud provider "
            "implementation exists yet; install a local model instead, e.g. "
            "`ollama pull llama3.2:3b`. Automatic downloads are disabled."
        )
    return ProviderUnavailable(
        f"No suitable local Ollama model is available ({reason}). Cloud fallback "
        "is disabled (AI_CLOUD_FALLBACK_ENABLED=false); refusing to switch to "
        "cloud inference implicitly. Install a local completion-capable model, "
        "e.g. `ollama pull llama3.2:3b`. Automatic downloads are disabled."
    )
