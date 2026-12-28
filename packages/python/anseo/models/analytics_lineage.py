from __future__ import annotations

from collections.abc import Mapping
from typing import TYPE_CHECKING, Any, Self, TypeVar, cast

from attrs import define as _attrs_define
from attrs import field as _attrs_field

if TYPE_CHECKING:
    from ..models.analytics_lineage_definitions_item import (
        AnalyticsLineageDefinitionsItem,
    )


T = TypeVar("T", bound="AnalyticsLineage")


@_attrs_define
class AnalyticsLineage:
    """
    Attributes:
        definitions (list[AnalyticsLineageDefinitionsItem]):
        metrics (list[str]):
        sources (list[str]):
    """

    definitions: list[AnalyticsLineageDefinitionsItem]
    metrics: list[str]
    sources: list[str]
    additional_properties: dict[str, Any] = _attrs_field(init=False, factory=dict)

    def to_dict(self) -> dict[str, Any]:
        definitions = []
        for definitions_item_data in self.definitions:
            definitions_item = definitions_item_data.to_dict()
            definitions.append(definitions_item)

        metrics = self.metrics

        sources = self.sources

        field_dict: dict[str, Any] = {}
        field_dict.update(self.additional_properties)
        field_dict.update(
            {
                "definitions": definitions,
                "metrics": metrics,
                "sources": sources,
            }
        )

        return field_dict

    @classmethod
    def from_dict(cls, src_dict: Mapping[str, Any]) -> Self:
        from ..models.analytics_lineage_definitions_item import (
            AnalyticsLineageDefinitionsItem,
        )

        d = dict(src_dict)
        definitions = []
        _definitions = d.pop("definitions")
        for definitions_item_data in _definitions:
            definitions_item = AnalyticsLineageDefinitionsItem.from_dict(
                definitions_item_data
            )

            definitions.append(definitions_item)

        metrics = cast(list[str], d.pop("metrics"))

        sources = cast(list[str], d.pop("sources"))

        analytics_lineage = cls(
            definitions=definitions,
            metrics=metrics,
            sources=sources,
        )

        analytics_lineage.additional_properties = d
        return analytics_lineage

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
