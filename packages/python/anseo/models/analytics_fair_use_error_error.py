from enum import Enum


class AnalyticsFairUseErrorError(str, Enum):
    ANALYTICS_FAIR_USE_LIMIT_EXCEEDED = "analytics_fair_use_limit_exceeded"

    def __str__(self) -> str:
        return str(self.value)
