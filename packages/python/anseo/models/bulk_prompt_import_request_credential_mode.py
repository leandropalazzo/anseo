from enum import Enum


class BulkPromptImportRequestCredentialMode(str, Enum):
    BYO_KEY = "byo_key"
    MANAGED = "managed"

    def __str__(self) -> str:
        return str(self.value)
