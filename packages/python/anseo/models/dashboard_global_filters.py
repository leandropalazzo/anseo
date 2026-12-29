from __future__ import annotations

import datetime
from collections.abc import Mapping
from typing import Any, Self, TypeVar, cast

from attrs import define as _attrs_define

from ..models.dashboard_global_filters_compare import DashboardGlobalFiltersCompare
from ..types import UNSET, Unset

T = TypeVar("T", bound="DashboardGlobalFilters")


@_attrs_define
class DashboardGlobalFilters:
    """
    Attributes:
        compare (DashboardGlobalFiltersCompare | Unset): Compare with the previous period (the default), or `none` to
            remove the comparison.
        domain (str | Unset):
        end_date (datetime.date | Unset):
        providers (list[str] | Unset):
        window_days (int | Unset):
    """

    compare: DashboardGlobalFiltersCompare | Unset = UNSET
    domain: str | Unset = UNSET
    end_date: datetime.date | Unset = UNSET
    providers: list[str] | Unset = UNSET
    window_days: int | Unset = UNSET

    def to_dict(self) -> dict[str, Any]:
        compare: str | Unset = UNSET
        if not isinstance(self.compare, Unset):
            compare = self.compare.value

        domain = self.domain

        end_date: str | Unset = UNSET
        if not isinstance(self.end_date, Unset):
            end_date = self.end_date.isoformat()

        providers: list[str] | Unset = UNSET
        if not isinstance(self.providers, Unset):
            providers = self.providers

        window_days = self.window_days

        field_dict: dict[str, Any] = {}

        field_dict.update({})
        if compare is not UNSET:
            field_dict["compare"] = compare
        if domain is not UNSET:
            field_dict["domain"] = domain
        if end_date is not UNSET:
            field_dict["end_date"] = end_date
        if providers is not UNSET:
            field_dict["providers"] = providers
        if window_days is not UNSET:
            field_dict["window_days"] = window_days

        return field_dict

    @classmethod
    def from_dict(cls, src_dict: Mapping[str, Any]) -> Self:
        d = dict(src_dict)
        _compare = d.pop("compare", UNSET)
        compare: DashboardGlobalFiltersCompare | Unset
        if isinstance(_compare, Unset):
            compare = UNSET
        else:
            compare = DashboardGlobalFiltersCompare(_compare)

        domain = d.pop("domain", UNSET)

        _end_date = d.pop("end_date", UNSET)
        end_date: datetime.date | Unset
        if isinstance(_end_date, Unset):
            end_date = UNSET
        else:
            end_date = datetime.date.fromisoformat(_end_date)

        providers = cast(list[str], d.pop("providers", UNSET))

        window_days = d.pop("window_days", UNSET)

        dashboard_global_filters = cls(
            compare=compare,
            domain=domain,
            end_date=end_date,
            providers=providers,
            window_days=window_days,
        )

        return dashboard_global_filters
