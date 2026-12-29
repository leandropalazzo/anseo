from __future__ import annotations

from collections.abc import Mapping
from typing import TYPE_CHECKING, Any, Self, TypeVar

from attrs import define as _attrs_define
from attrs import field as _attrs_field

if TYPE_CHECKING:
    from ..models.analytics_metric_list_response_metrics_item import (
        AnalyticsMetricListResponseMetricsItem,
    )


T = TypeVar("T", bound="AnalyticsMetricListResponse")


@_attrs_define
class AnalyticsMetricListResponse:
    """
    Attributes:
        catalog_version (str):
        metrics (list[AnalyticsMetricListResponseMetricsItem]):
    """

    catalog_version: str
    metrics: list[AnalyticsMetricListResponseMetricsItem]
    additional_properties: dict[str, Any] = _attrs_field(init=False, factory=dict)

    def to_dict(self) -> dict[str, Any]:
        catalog_version = self.catalog_version

        metrics = []
        for metrics_item_data in self.metrics:
            metrics_item = metrics_item_data.to_dict()
            metrics.append(metrics_item)

        field_dict: dict[str, Any] = {}
        field_dict.update(self.additional_properties)
        field_dict.update(
            {
                "catalog_version": catalog_version,
                "metrics": metrics,
            }
        )

        return field_dict

    @classmethod
    def from_dict(cls, src_dict: Mapping[str, Any]) -> Self:
        from ..models.analytics_metric_list_response_metrics_item import (
            AnalyticsMetricListResponseMetricsItem,
        )

        d = dict(src_dict)
        catalog_version = d.pop("catalog_version")

        metrics = []
        _metrics = d.pop("metrics")
        for metrics_item_data in _metrics:
            metrics_item = AnalyticsMetricListResponseMetricsItem.from_dict(
                metrics_item_data
            )

            metrics.append(metrics_item)

        analytics_metric_list_response = cls(
            catalog_version=catalog_version,
            metrics=metrics,
        )

        analytics_metric_list_response.additional_properties = d
        return analytics_metric_list_response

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
