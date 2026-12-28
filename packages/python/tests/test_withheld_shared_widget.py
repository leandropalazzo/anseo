"""Decode dashboard and analytics responses with the generated Python client."""

from anseo.models.analytics_ask_response import AnalyticsAskResponse
from anseo.models.error import Error
from anseo.models.shared_dashboard import SharedDashboard


def test_generated_client_decodes_a_withheld_shared_widget() -> None:
    decoded = SharedDashboard.from_dict(
        {
            "name": "Shared",
            "description": None,
            "global_filters": {"window_days": 7},
            "compare": {"requested": "previous_period", "applied": "previous_period"},
            "widgets": [
                {
                    "widget_type": "kpi",
                    "title": None,
                    "x": 0,
                    "y": 0,
                    "w": 4,
                    "h": 2,
                    "options": {},
                    "widget": None,
                    "error": {"code": "billing_forbidden"},
                }
            ],
        }
    )
    item = decoded.widgets[0]
    assert item.widget is None
    assert item.title is None
    assert item.options.to_dict() == {}


def test_generated_client_decodes_dashboard_400_and_403() -> None:
    bad = Error.from_dict(
        {
            "error": "invalid_parameters",
            "message": "invalid parameters",
            "missing_parameters": [],
            "unused_parameters": [],
            "type_mismatches": [{"parameter": "window_days", "expected": "integer", "message": "out of range"}],
        }
    )
    assert bad.error == "invalid_parameters"
    assert bad.message == "invalid parameters"

    denied = Error.from_dict({"error": "auth_forbidden", "message": "missing capability", "detail": "missing capability"})
    assert denied.error == "auth_forbidden"
    assert denied.message == "missing capability"

    unavailable = Error.from_dict({"error": "service_unavailable", "message": "role lookup failed", "detail": "role lookup failed"})
    assert unavailable.error == "service_unavailable"
    assert unavailable.message == "role lookup failed"


def test_generated_client_decodes_a_no_match_answer_with_null_lineage() -> None:
    decoded = AnalyticsAskResponse.from_dict(
        {
            "status": "no_match",
            "answer": "No governed recipe matched that question.",
            "widget": None,
            "lineage": None,
            "credits_charged": 0,
            "fair_use": {
                "limit": 10,
                "remaining": 9,
                "reset_at": "2026-12-29T00:00:00Z",
                "daily_limit": 100,
                "daily_remaining": 99,
                "daily_reset_at": "2026-12-30T00:00:00Z",
            },
            "suggested_recipes": [],
        }
    )
    assert decoded.lineage is None
    assert decoded.widget is None
    assert decoded.status.value == "no_match"
