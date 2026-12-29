from enum import Enum


class UpdateScheduleRequestCredentialMode(str, Enum):
    AUTO = "auto"
    BYO_KEY = "byo_key"
    MANAGED = "managed"

    def __str__(self) -> str:
        return str(self.value)
