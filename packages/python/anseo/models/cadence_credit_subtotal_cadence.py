from enum import Enum


class CadenceCreditSubtotalCadence(str, Enum):
    DAILY = "daily"
    VALUE_1 = "2x_week"
    WEEKLY = "weekly"

    def __str__(self) -> str:
        return str(self.value)
