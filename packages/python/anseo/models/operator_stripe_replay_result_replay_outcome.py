from enum import Enum


class OperatorStripeReplayResultReplayOutcome(str, Enum):
    DUPLICATE = "duplicate"
    FAILED = "failed"
    IGNORED_STALE = "ignored_stale"
    IGNORED_UNHANDLED = "ignored_unhandled"
    PROCESSED = "processed"

    def __str__(self) -> str:
        return str(self.value)
