from enum import Enum


class OperatorStripeEventSource(str, Enum):
    GLOBAL = "global"
    ORG_PATH = "org_path"

    def __str__(self) -> str:
        return str(self.value)
