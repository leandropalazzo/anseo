from enum import Enum


class BulkPromptEngineProvider(str, Enum):
    ANTHROPIC = "anthropic"
    GEMINI = "gemini"
    GROK = "grok"
    MISTRAL = "mistral"
    OPENAI = "openai"
    OPENROUTER = "openrouter"
    PERPLEXITY = "perplexity"

    def __str__(self) -> str:
        return str(self.value)
