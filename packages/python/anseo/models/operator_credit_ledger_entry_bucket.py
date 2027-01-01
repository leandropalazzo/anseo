from enum import Enum


class OperatorCreditLedgerEntryBucket(str, Enum):
    MONTHLY = "monthly"
    TOPUP = "topup"

    def __str__(self) -> str:
        return str(self.value)
