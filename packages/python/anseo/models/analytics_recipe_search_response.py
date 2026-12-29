from __future__ import annotations

from collections.abc import Mapping
from typing import TYPE_CHECKING, Any, Self, TypeVar

from attrs import define as _attrs_define
from attrs import field as _attrs_field

if TYPE_CHECKING:
    from ..models.analytics_recipe_summary import AnalyticsRecipeSummary


T = TypeVar("T", bound="AnalyticsRecipeSearchResponse")


@_attrs_define
class AnalyticsRecipeSearchResponse:
    """
    Attributes:
        catalog_version (str):
        recipes (list[AnalyticsRecipeSummary]):
    """

    catalog_version: str
    recipes: list[AnalyticsRecipeSummary]
    additional_properties: dict[str, Any] = _attrs_field(init=False, factory=dict)

    def to_dict(self) -> dict[str, Any]:
        catalog_version = self.catalog_version

        recipes = []
        for recipes_item_data in self.recipes:
            recipes_item = recipes_item_data.to_dict()
            recipes.append(recipes_item)

        field_dict: dict[str, Any] = {}
        field_dict.update(self.additional_properties)
        field_dict.update(
            {
                "catalog_version": catalog_version,
                "recipes": recipes,
            }
        )

        return field_dict

    @classmethod
    def from_dict(cls, src_dict: Mapping[str, Any]) -> Self:
        from ..models.analytics_recipe_summary import AnalyticsRecipeSummary

        d = dict(src_dict)
        catalog_version = d.pop("catalog_version")

        recipes = []
        _recipes = d.pop("recipes")
        for recipes_item_data in _recipes:
            recipes_item = AnalyticsRecipeSummary.from_dict(recipes_item_data)

            recipes.append(recipes_item)

        analytics_recipe_search_response = cls(
            catalog_version=catalog_version,
            recipes=recipes,
        )

        analytics_recipe_search_response.additional_properties = d
        return analytics_recipe_search_response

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
