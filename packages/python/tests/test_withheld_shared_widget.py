"""Decode dashboard error responses with the generated Python client."""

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
