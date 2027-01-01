from enum import Enum


class OperatorCreditAdjustmentRequestBucket(str, Enum):
    MONTHLY = "monthly"
    TOPUP = "topup"

    def __str__(self) -> str:
        return str(self.value)
