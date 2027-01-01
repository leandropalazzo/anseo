from enum import Enum


class OperatorOrgCreditsPlan(str, Enum):
    AGENCY = "agency"
    ENTERPRISE = "enterprise"
    FREE = "free"
    PRO = "pro"
    STARTER = "starter"

    def __str__(self) -> str:
        return str(self.value)
