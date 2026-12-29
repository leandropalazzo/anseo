from __future__ import annotations

from collections.abc import Mapping
from typing import TYPE_CHECKING, Any, Self, TypeVar, cast

from attrs import define as _attrs_define
from attrs import field as _attrs_field

from ..models.analytics_ask_response_credits_charged import (
    AnalyticsAskResponseCreditsCharged,
)
from ..models.analytics_ask_response_status import AnalyticsAskResponseStatus

if TYPE_CHECKING:
    from ..models.analytics_ask_response_fair_use import AnalyticsAskResponseFairUse
    from ..models.analytics_ask_response_suggested_recipes_item import (
        AnalyticsAskResponseSuggestedRecipesItem,
    )
    from ..models.analytics_lineage import AnalyticsLineage
    from ..models.widget_spec import WidgetSpec


T = TypeVar("T", bound="AnalyticsAskResponse")


@_attrs_define
class AnalyticsAskResponse:
    """
    Attributes:
        answer (str):
        credits_charged (AnalyticsAskResponseCreditsCharged):
        fair_use (AnalyticsAskResponseFairUse):
        lineage (AnalyticsLineage | None): Null when no recipe matched.
        status (AnalyticsAskResponseStatus):
        suggested_recipes (list[AnalyticsAskResponseSuggestedRecipesItem]):
        widget (None | WidgetSpec): Null when no recipe matched.
    """

    answer: str
    credits_charged: AnalyticsAskResponseCreditsCharged
    fair_use: AnalyticsAskResponseFairUse
    lineage: AnalyticsLineage | None
    status: AnalyticsAskResponseStatus
    suggested_recipes: list[AnalyticsAskResponseSuggestedRecipesItem]
    widget: None | WidgetSpec
    additional_properties: dict[str, Any] = _attrs_field(init=False, factory=dict)

    def to_dict(self) -> dict[str, Any]:
        from ..models.analytics_lineage import AnalyticsLineage
        from ..models.widget_spec import WidgetSpec

        answer = self.answer

        credits_charged = self.credits_charged.value

        fair_use = self.fair_use.to_dict()

        lineage: dict[str, Any] | None
        if isinstance(self.lineage, AnalyticsLineage):
            lineage = self.lineage.to_dict()
        else:
            lineage = self.lineage

        status = self.status.value

        suggested_recipes = []
        for suggested_recipes_item_data in self.suggested_recipes:
            suggested_recipes_item = suggested_recipes_item_data.to_dict()
            suggested_recipes.append(suggested_recipes_item)

        widget: dict[str, Any] | None
        if isinstance(self.widget, WidgetSpec):
            widget = self.widget.to_dict()
        else:
            widget = self.widget

        field_dict: dict[str, Any] = {}
        field_dict.update(self.additional_properties)
        field_dict.update(
            {
                "answer": answer,
                "credits_charged": credits_charged,
                "fair_use": fair_use,
                "lineage": lineage,
                "status": status,
                "suggested_recipes": suggested_recipes,
                "widget": widget,
            }
        )

        return field_dict

    @classmethod
    def from_dict(cls, src_dict: Mapping[str, Any]) -> Self:
        from ..models.analytics_ask_response_fair_use import AnalyticsAskResponseFairUse
        from ..models.analytics_ask_response_suggested_recipes_item import (
            AnalyticsAskResponseSuggestedRecipesItem,
        )
        from ..models.analytics_lineage import AnalyticsLineage
        from ..models.widget_spec import WidgetSpec

        d = dict(src_dict)
        answer = d.pop("answer")

        credits_charged = AnalyticsAskResponseCreditsCharged(d.pop("credits_charged"))

        fair_use = AnalyticsAskResponseFairUse.from_dict(d.pop("fair_use"))

        def _parse_lineage(data: object) -> AnalyticsLineage | None:
            if data is None:
                return data
            try:
                if not isinstance(data, dict):
                    raise TypeError()
                lineage_type_0 = AnalyticsLineage.from_dict(data)

                return lineage_type_0
            except (TypeError, ValueError, AttributeError, KeyError):
                pass
            return cast(AnalyticsLineage | None, data)

        lineage = _parse_lineage(d.pop("lineage"))

        status = AnalyticsAskResponseStatus(d.pop("status"))

        suggested_recipes = []
        _suggested_recipes = d.pop("suggested_recipes")
        for suggested_recipes_item_data in _suggested_recipes:
            suggested_recipes_item = AnalyticsAskResponseSuggestedRecipesItem.from_dict(
                suggested_recipes_item_data
            )

            suggested_recipes.append(suggested_recipes_item)

        def _parse_widget(data: object) -> None | WidgetSpec:
            if data is None:
                return data
            try:
                if not isinstance(data, dict):
                    raise TypeError()
                widget_type_0 = WidgetSpec.from_dict(data)

                return widget_type_0
            except (TypeError, ValueError, AttributeError, KeyError):
                pass
            return cast(None | WidgetSpec, data)

        widget = _parse_widget(d.pop("widget"))

        analytics_ask_response = cls(
            answer=answer,
            credits_charged=credits_charged,
            fair_use=fair_use,
            lineage=lineage,
            status=status,
            suggested_recipes=suggested_recipes,
            widget=widget,
        )

        analytics_ask_response.additional_properties = d
        return analytics_ask_response

    @property
    def additional_keys(self) -> list[str]:
        return list(self.additional_properties.keys())

    def __getitem__(self, key: str) -> Any:
        return self.additional_properties[key]

    def __setitem__(self, key: str, value: Any) -> None:
        self.additional_properties[key] = value

    def __delitem__(self, key: str) -> None:
        del self.additional_properties[key]

    def __contains__(self, key: str) -> bool:
        return key in self.additional_properties
