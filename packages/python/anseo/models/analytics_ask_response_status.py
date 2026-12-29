from enum import Enum


class AnalyticsAskResponseStatus(str, Enum):
    NO_MATCH = "no_match"
    OK = "ok"

    def __str__(self) -> str:
        return str(self.value)
