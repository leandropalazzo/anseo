from __future__ import annotations

from collections.abc import Mapping
from typing import TYPE_CHECKING, Any, Self, TypeVar

from attrs import define as _attrs_define
from attrs import field as _attrs_field

if TYPE_CHECKING:
    from ..models.analytics_lineage import AnalyticsLineage
    from ..models.analytics_recipe_defaults import AnalyticsRecipeDefaults
    from ..models.analytics_recipe_output_shape import AnalyticsRecipeOutputShape
    from ..models.analytics_recipe_parameter_schema import (
        AnalyticsRecipeParameterSchema,
    )


T = TypeVar("T", bound="AnalyticsRecipe")


@_attrs_define
class AnalyticsRecipe:
    """
    Attributes:
        catalog_version (str):
        defaults (AnalyticsRecipeDefaults):
        description (str):
        freshness_rule (str):
        lineage (AnalyticsLineage):
        output_shape (AnalyticsRecipeOutputShape):
        parameter_schema (AnalyticsRecipeParameterSchema):
        recipe_id (str):
        title (str):
        version (int):
    """

    catalog_version: str
    defaults: AnalyticsRecipeDefaults
    description: str
    freshness_rule: str
    lineage: AnalyticsLineage
    output_shape: AnalyticsRecipeOutputShape
    parameter_schema: AnalyticsRecipeParameterSchema
    recipe_id: str
    title: str
    version: int
    additional_properties: dict[str, Any] = _attrs_field(init=False, factory=dict)

    def to_dict(self) -> dict[str, Any]:
        catalog_version = self.catalog_version

        defaults = self.defaults.to_dict()

        description = self.description

        freshness_rule = self.freshness_rule

        lineage = self.lineage.to_dict()

        output_shape = self.output_shape.to_dict()

        parameter_schema = self.parameter_schema.to_dict()

        recipe_id = self.recipe_id

        title = self.title

        version = self.version

        field_dict: dict[str, Any] = {}
        field_dict.update(self.additional_properties)
        field_dict.update(
            {
                "catalog_version": catalog_version,
                "defaults": defaults,
                "description": description,
                "freshness_rule": freshness_rule,
                "lineage": lineage,
                "output_shape": output_shape,
                "parameter_schema": parameter_schema,
                "recipe_id": recipe_id,
                "title": title,
                "version": version,
            }
        )

        return field_dict

    @classmethod
    def from_dict(cls, src_dict: Mapping[str, Any]) -> Self:
        from ..models.analytics_lineage import AnalyticsLineage
        from ..models.analytics_recipe_defaults import AnalyticsRecipeDefaults
        from ..models.analytics_recipe_output_shape import AnalyticsRecipeOutputShape
        from ..models.analytics_recipe_parameter_schema import (
            AnalyticsRecipeParameterSchema,
        )

        d = dict(src_dict)
        catalog_version = d.pop("catalog_version")

        defaults = AnalyticsRecipeDefaults.from_dict(d.pop("defaults"))

        description = d.pop("description")

        freshness_rule = d.pop("freshness_rule")

        lineage = AnalyticsLineage.from_dict(d.pop("lineage"))

        output_shape = AnalyticsRecipeOutputShape.from_dict(d.pop("output_shape"))

        parameter_schema = AnalyticsRecipeParameterSchema.from_dict(
            d.pop("parameter_schema")
        )

        recipe_id = d.pop("recipe_id")

        title = d.pop("title")

        version = d.pop("version")

        analytics_recipe = cls(
            catalog_version=catalog_version,
            defaults=defaults,
            description=description,
            freshness_rule=freshness_rule,
            lineage=lineage,
            output_shape=output_shape,
            parameter_schema=parameter_schema,
            recipe_id=recipe_id,
            title=title,
            version=version,
        )

        analytics_recipe.additional_properties = d
        return analytics_recipe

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
