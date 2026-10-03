"""Typed adapter errors (04 §3). The job layer maps them to retry policy (02 §7)."""

from __future__ import annotations


class AdapterError(Exception):
    """Base class. `retryable` is the default retry policy for the class."""

    retryable: bool = False

    def __init__(self, message: str = "") -> None:
        super().__init__(message)
        self.message = message

    @property
    def error_class(self) -> str:
        return type(self).__name__


class InvalidInput(AdapterError):
    pass


class RateLimited(AdapterError):
    retryable = True

    def __init__(self, message: str = "", retry_after: float | None = None) -> None:
        super().__init__(message)
        self.retry_after = retry_after


class ChallengeRequired(AdapterError):
    pass


class Blocked(AdapterError):
    """Never retried automatically (02 §7)."""


class SourceUnavailable(AdapterError):
    retryable = True


class ParseError(AdapterError):
    pass


class Timeout(AdapterError):
    retryable = True


class NotConfigured(AdapterError):
    pass


ERROR_CLASSES: dict[str, type[AdapterError]] = {
    cls.__name__: cls
    for cls in (
        InvalidInput,
        RateLimited,
        ChallengeRequired,
        Blocked,
        SourceUnavailable,
        ParseError,
        Timeout,
        NotConfigured,
    )
}
