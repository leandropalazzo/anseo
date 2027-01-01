from enum import Enum


class OperatorCreditAdjustmentBucket(str, Enum):
    MONTHLY = "monthly"
    TOPUP = "topup"

    def __str__(self) -> str:
        return str(self.value)
