from enum import Enum


class DashboardCreateRequestTemplateId(str, Enum):
    AGENCY_CLIENT_REPORT = "agency_client_report"
    EXECUTIVE_OVERVIEW = "executive_overview"
    MULTI_LLM_SOV = "multi_llm_sov"
    TECHNICAL_READINESS_APEX_PARITY = "technical_readiness_apex_parity"

    def __str__(self) -> str:
        return str(self.value)
