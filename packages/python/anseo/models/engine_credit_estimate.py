from __future__ import annotations

from collections.abc import Mapping
from typing import Any, Self, TypeVar

from attrs import define as _attrs_define
from attrs import field as _attrs_field

T = TypeVar("T", bound="EngineCreditEstimate")


@_attrs_define
class EngineCreditEstimate:
    """
    Attributes:
        provider (str):
        model (str):
        search (bool):
        tier (str): Run credit tier.
        qcr (int): Cost of one run (4 qcr = 1 credit).
        runs_per_month (int):
        monthly_qcr (int):
    """

    provider: str
    model: str
    search: bool
    tier: str
    qcr: int
    runs_per_month: int
    monthly_qcr: int
    additional_properties: dict[str, Any] = _attrs_field(init=False, factory=dict)

    def to_dict(self) -> dict[str, Any]:
        provider = self.provider

        model = self.model

        search = self.search

        tier = self.tier

        qcr = self.qcr

        runs_per_month = self.runs_per_month

        monthly_qcr = self.monthly_qcr

        field_dict: dict[str, Any] = {}
        field_dict.update(self.additional_properties)
        field_dict.update(
            {
                "provider": provider,
                "model": model,
                "search": search,
                "tier": tier,
                "qcr": qcr,
                "runs_per_month": runs_per_month,
                "monthly_qcr": monthly_qcr,
            }
        )

        return field_dict

    @classmethod
    def from_dict(cls, src_dict: Mapping[str, Any]) -> Self:
        d = dict(src_dict)
        provider = d.pop("provider")

        model = d.pop("model")

        search = d.pop("search")

        tier = d.pop("tier")

        qcr = d.pop("qcr")

        runs_per_month = d.pop("runs_per_month")

        monthly_qcr = d.pop("monthly_qcr")

        engine_credit_estimate = cls(
            provider=provider,
            model=model,
            search=search,
            tier=tier,
            qcr=qcr,
            runs_per_month=runs_per_month,
            monthly_qcr=monthly_qcr,
        )

        engine_credit_estimate.additional_properties = d
        return engine_credit_estimate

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
