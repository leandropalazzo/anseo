from enum import Enum


class SetupStatusActivationState(str, Enum):
    ACTIVATED = "activated"
    NEEDS_ONBOARDING = "needs_onboarding"
    NEEDS_SETUP = "needs_setup"
    ONBOARDING_COMPLETE = "onboarding_complete"

    def __str__(self) -> str:
        return str(self.value)
