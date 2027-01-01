from enum import Enum


class OperatorStripeEventAttemptKind(str, Enum):
    DELIVERY = "delivery"
    REPLAY = "replay"

    def __str__(self) -> str:
        return str(self.value)
