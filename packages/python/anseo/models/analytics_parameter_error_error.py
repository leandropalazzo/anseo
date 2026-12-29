from enum import Enum


class AnalyticsParameterErrorError(str, Enum):
    INVALID_PARAMETERS = "invalid_parameters"

    def __str__(self) -> str:
        return str(self.value)
