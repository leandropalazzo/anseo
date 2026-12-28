from enum import Enum


class SharedDashboardWidgetsItemErrorCode(str, Enum):
    BILLING_FORBIDDEN = "billing_forbidden"
    BRAND_FORBIDDEN = "brand_forbidden"
    BRAND_NOT_FOUND = "brand_not_found"
    DOMAIN_NOT_FOUND = "domain_not_found"
    INVALID_PARAMETERS = "invalid_parameters"
    RECIPE_FAILED = "recipe_failed"
    RECIPE_TIMEOUT = "recipe_timeout"

    def __str__(self) -> str:
        return str(self.value)
