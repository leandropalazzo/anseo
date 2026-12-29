from __future__ import annotations

from collections.abc import Mapping
from typing import Any, Self, TypeVar, cast

from attrs import define as _attrs_define
from attrs import field as _attrs_field

T = TypeVar("T", bound="AnalyticsRecipeSummary")


@_attrs_define
class AnalyticsRecipeSummary:
    """
    Attributes:
        description (str):
        matched_topics (list[str]):
        recipe_id (str):
        title (str):
        version (int):
    """

    description: str
    matched_topics: list[str]
    recipe_id: str
    title: str
    version: int
    additional_properties: dict[str, Any] = _attrs_field(init=False, factory=dict)

    def to_dict(self) -> dict[str, Any]:
        description = self.description

        matched_topics = self.matched_topics

        recipe_id = self.recipe_id

        title = self.title

        version = self.version

        field_dict: dict[str, Any] = {}
        field_dict.update(self.additional_properties)
        field_dict.update(
            {
                "description": description,
                "matched_topics": matched_topics,
                "recipe_id": recipe_id,
                "title": title,
                "version": version,
            }
        )

        return field_dict

    @classmethod
    def from_dict(cls, src_dict: Mapping[str, Any]) -> Self:
        d = dict(src_dict)
        description = d.pop("description")

        matched_topics = cast(list[str], d.pop("matched_topics"))

        recipe_id = d.pop("recipe_id")

        title = d.pop("title")

        version = d.pop("version")

        analytics_recipe_summary = cls(
            description=description,
            matched_topics=matched_topics,
            recipe_id=recipe_id,
            title=title,
            version=version,
        )

        analytics_recipe_summary.additional_properties = d
        return analytics_recipe_summary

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
