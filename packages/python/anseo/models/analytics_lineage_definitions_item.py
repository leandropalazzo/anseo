from __future__ import annotations

from collections.abc import Mapping
from typing import Any, Self, TypeVar

from attrs import define as _attrs_define
from attrs import field as _attrs_field

T = TypeVar("T", bound="AnalyticsLineageDefinitionsItem")


@_attrs_define
class AnalyticsLineageDefinitionsItem:
    """
    Attributes:
        definition (str):
        grain (str):
        metric_id (str):
        version (int):
    """

    definition: str
    grain: str
    metric_id: str
    version: int
    additional_properties: dict[str, Any] = _attrs_field(init=False, factory=dict)

    def to_dict(self) -> dict[str, Any]:
        definition = self.definition

        grain = self.grain

        metric_id = self.metric_id

        version = self.version

        field_dict: dict[str, Any] = {}
        field_dict.update(self.additional_properties)
        field_dict.update(
            {
                "definition": definition,
                "grain": grain,
                "metric_id": metric_id,
                "version": version,
            }
        )

        return field_dict

    @classmethod
    def from_dict(cls, src_dict: Mapping[str, Any]) -> Self:
        d = dict(src_dict)
        definition = d.pop("definition")

        grain = d.pop("grain")

        metric_id = d.pop("metric_id")

        version = d.pop("version")

        analytics_lineage_definitions_item = cls(
            definition=definition,
            grain=grain,
            metric_id=metric_id,
            version=version,
        )

        analytics_lineage_definitions_item.additional_properties = d
        return analytics_lineage_definitions_item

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
