from __future__ import annotations

from collections.abc import Mapping
from typing import Any, Self, TypeVar

from attrs import define as _attrs_define
from attrs import field as _attrs_field

from ..models.cadence_credit_subtotal_cadence import CadenceCreditSubtotalCadence

T = TypeVar("T", bound="CadenceCreditSubtotal")


@_attrs_define
class CadenceCreditSubtotal:
    """
    Attributes:
        cadence (CadenceCreditSubtotalCadence):
        prompts (int):
        runs_per_month (int):
        monthly_qcr (int):
    """

    cadence: CadenceCreditSubtotalCadence
    prompts: int
    runs_per_month: int
    monthly_qcr: int
    additional_properties: dict[str, Any] = _attrs_field(init=False, factory=dict)

    def to_dict(self) -> dict[str, Any]:
        cadence = self.cadence.value

        prompts = self.prompts

        runs_per_month = self.runs_per_month

        monthly_qcr = self.monthly_qcr

        field_dict: dict[str, Any] = {}
        field_dict.update(self.additional_properties)
        field_dict.update(
            {
                "cadence": cadence,
                "prompts": prompts,
                "runs_per_month": runs_per_month,
                "monthly_qcr": monthly_qcr,
            }
        )

        return field_dict

    @classmethod
    def from_dict(cls, src_dict: Mapping[str, Any]) -> Self:
        d = dict(src_dict)
        cadence = CadenceCreditSubtotalCadence(d.pop("cadence"))

        prompts = d.pop("prompts")

        runs_per_month = d.pop("runs_per_month")

        monthly_qcr = d.pop("monthly_qcr")

        cadence_credit_subtotal = cls(
            cadence=cadence,
            prompts=prompts,
            runs_per_month=runs_per_month,
            monthly_qcr=monthly_qcr,
        )

        cadence_credit_subtotal.additional_properties = d
        return cadence_credit_subtotal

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
