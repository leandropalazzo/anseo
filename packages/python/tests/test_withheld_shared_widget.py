"""Decode a withheld shared-widget response with the generated Python client."""

from anseo.models.shared_dashboard import SharedDashboard


def withheld_response() -> dict:
    return {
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


def test_generated_client_decodes_a_withheld_shared_widget() -> None:
    decoded = SharedDashboard.from_dict(withheld_response())
    item = decoded.widgets[0]
    assert item.widget is None
    assert item.title is None
    assert item.options.to_dict() == {}
    assert item.error.code.value == "billing_forbidden"
