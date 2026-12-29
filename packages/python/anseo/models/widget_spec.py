from __future__ import annotations

from collections.abc import Mapping
from typing import TYPE_CHECKING, Any, Self, TypeVar

from attrs import define as _attrs_define
from attrs import field as _attrs_field

from ..models.widget_spec_chart_type import WidgetSpecChartType
from ..models.widget_spec_status import WidgetSpecStatus
from ..models.widget_spec_widget_spec_version import WidgetSpecWidgetSpecVersion
from ..types import UNSET, Unset

if TYPE_CHECKING:
    from ..models.analytics_kpi import AnalyticsKpi
    from ..models.analytics_lineage import AnalyticsLineage
    from ..models.analytics_provenance import AnalyticsProvenance
    from ..models.analytics_series import AnalyticsSeries
    from ..models.analytics_table import AnalyticsTable
    from ..models.widget_spec_axes import WidgetSpecAxes
    from ..models.widget_spec_freshness import WidgetSpecFreshness
    from ..models.widget_spec_parameters import WidgetSpecParameters


T = TypeVar("T", bound="WidgetSpec")


@_attrs_define
class WidgetSpec:
    """
    Attributes:
        axes (WidgetSpecAxes):
        catalog_version (str):
        chart_type (WidgetSpecChartType):
        freshness (WidgetSpecFreshness):
        kpi_summary (list[AnalyticsKpi]):
        lineage (AnalyticsLineage):
        parameters (WidgetSpecParameters):
        provenance (AnalyticsProvenance):
        recipe_id (str):
        recipe_version (int):
        series (list[AnalyticsSeries]):
        status (WidgetSpecStatus):
        table (AnalyticsTable):
        title (str):
        widget_spec_version (WidgetSpecWidgetSpecVersion):
        message (str | Unset):
    """

    axes: WidgetSpecAxes
    catalog_version: str
    chart_type: WidgetSpecChartType
    freshness: WidgetSpecFreshness
    kpi_summary: list[AnalyticsKpi]
    lineage: AnalyticsLineage
    parameters: WidgetSpecParameters
    provenance: AnalyticsProvenance
    recipe_id: str
    recipe_version: int
    series: list[AnalyticsSeries]
    status: WidgetSpecStatus
    table: AnalyticsTable
    title: str
    widget_spec_version: WidgetSpecWidgetSpecVersion
    message: str | Unset = UNSET
    additional_properties: dict[str, Any] = _attrs_field(init=False, factory=dict)

    def to_dict(self) -> dict[str, Any]:
        axes = self.axes.to_dict()

        catalog_version = self.catalog_version

        chart_type = self.chart_type.value

        freshness = self.freshness.to_dict()

        kpi_summary = []
        for kpi_summary_item_data in self.kpi_summary:
            kpi_summary_item = kpi_summary_item_data.to_dict()
            kpi_summary.append(kpi_summary_item)

        lineage = self.lineage.to_dict()

        parameters = self.parameters.to_dict()

        provenance = self.provenance.to_dict()

        recipe_id = self.recipe_id

        recipe_version = self.recipe_version

        series = []
        for series_item_data in self.series:
            series_item = series_item_data.to_dict()
            series.append(series_item)

        status = self.status.value

        table = self.table.to_dict()

        title = self.title

        widget_spec_version = self.widget_spec_version.value

        message = self.message

        field_dict: dict[str, Any] = {}
        field_dict.update(self.additional_properties)
        field_dict.update(
            {
                "axes": axes,
                "catalog_version": catalog_version,
                "chart_type": chart_type,
                "freshness": freshness,
                "kpi_summary": kpi_summary,
                "lineage": lineage,
                "parameters": parameters,
                "provenance": provenance,
                "recipe_id": recipe_id,
                "recipe_version": recipe_version,
                "series": series,
                "status": status,
                "table": table,
                "title": title,
                "widget_spec_version": widget_spec_version,
            }
        )
        if message is not UNSET:
            field_dict["message"] = message

        return field_dict

    @classmethod
    def from_dict(cls, src_dict: Mapping[str, Any]) -> Self:
        from ..models.analytics_kpi import AnalyticsKpi
        from ..models.analytics_lineage import AnalyticsLineage
        from ..models.analytics_provenance import AnalyticsProvenance
        from ..models.analytics_series import AnalyticsSeries
        from ..models.analytics_table import AnalyticsTable
        from ..models.widget_spec_axes import WidgetSpecAxes
        from ..models.widget_spec_freshness import WidgetSpecFreshness
        from ..models.widget_spec_parameters import WidgetSpecParameters

        d = dict(src_dict)
        axes = WidgetSpecAxes.from_dict(d.pop("axes"))

        catalog_version = d.pop("catalog_version")

        chart_type = WidgetSpecChartType(d.pop("chart_type"))

        freshness = WidgetSpecFreshness.from_dict(d.pop("freshness"))

        kpi_summary = []
        _kpi_summary = d.pop("kpi_summary")
        for kpi_summary_item_data in _kpi_summary:
            kpi_summary_item = AnalyticsKpi.from_dict(kpi_summary_item_data)

            kpi_summary.append(kpi_summary_item)

        lineage = AnalyticsLineage.from_dict(d.pop("lineage"))

        parameters = WidgetSpecParameters.from_dict(d.pop("parameters"))

        provenance = AnalyticsProvenance.from_dict(d.pop("provenance"))

        recipe_id = d.pop("recipe_id")

        recipe_version = d.pop("recipe_version")

        series = []
        _series = d.pop("series")
        for series_item_data in _series:
            series_item = AnalyticsSeries.from_dict(series_item_data)

            series.append(series_item)

        status = WidgetSpecStatus(d.pop("status"))

        table = AnalyticsTable.from_dict(d.pop("table"))

        title = d.pop("title")

        widget_spec_version = WidgetSpecWidgetSpecVersion(d.pop("widget_spec_version"))

        message = d.pop("message", UNSET)

        widget_spec = cls(
            axes=axes,
            catalog_version=catalog_version,
            chart_type=chart_type,
            freshness=freshness,
            kpi_summary=kpi_summary,
            lineage=lineage,
            parameters=parameters,
            provenance=provenance,
            recipe_id=recipe_id,
            recipe_version=recipe_version,
            series=series,
            status=status,
            table=table,
            title=title,
            widget_spec_version=widget_spec_version,
            message=message,
        )

        widget_spec.additional_properties = d
        return widget_spec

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
