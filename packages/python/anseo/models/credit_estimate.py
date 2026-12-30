from __future__ import annotations

from collections.abc import Mapping
from typing import TYPE_CHECKING, Any, Self, TypeVar, cast

from attrs import define as _attrs_define
from attrs import field as _attrs_field

from ..types import UNSET, Unset

if TYPE_CHECKING:
    from ..models.cadence_credit_subtotal import CadenceCreditSubtotal
    from ..models.cadence_factors import CadenceFactors
    from ..models.engine_credit_estimate import EngineCreditEstimate


T = TypeVar("T", bound="CreditEstimate")


@_attrs_define
class CreditEstimate:
    """
    Attributes:
        engines (list[EngineCreditEstimate]):
        cadence_subtotals (list[CadenceCreditSubtotal]):
        monthly_qcr (int):
        monthly_credits (str): monthly_qcr / 4 as an exact decimal.
        cadence_factors (CadenceFactors): Runs per month for each cadence: daily 30, 2x_week 8, weekly 4.
        remaining_qcr (int | None | Unset):
        remaining_credits (None | str | Unset):
    """

    engines: list[EngineCreditEstimate]
    cadence_subtotals: list[CadenceCreditSubtotal]
    monthly_qcr: int
    monthly_credits: str
    cadence_factors: CadenceFactors
    remaining_qcr: int | None | Unset = UNSET
    remaining_credits: None | str | Unset = UNSET
    additional_properties: dict[str, Any] = _attrs_field(init=False, factory=dict)

    def to_dict(self) -> dict[str, Any]:
        engines = []
        for engines_item_data in self.engines:
            engines_item = engines_item_data.to_dict()
            engines.append(engines_item)

        cadence_subtotals = []
        for cadence_subtotals_item_data in self.cadence_subtotals:
            cadence_subtotals_item = cadence_subtotals_item_data.to_dict()
            cadence_subtotals.append(cadence_subtotals_item)

        monthly_qcr = self.monthly_qcr

        monthly_credits = self.monthly_credits

        cadence_factors = self.cadence_factors.to_dict()

        remaining_qcr: int | None | Unset
        if isinstance(self.remaining_qcr, Unset):
            remaining_qcr = UNSET
        else:
            remaining_qcr = self.remaining_qcr

        remaining_credits: None | str | Unset
        if isinstance(self.remaining_credits, Unset):
            remaining_credits = UNSET
        else:
            remaining_credits = self.remaining_credits

        field_dict: dict[str, Any] = {}
        field_dict.update(self.additional_properties)
        field_dict.update(
            {
                "engines": engines,
                "cadence_subtotals": cadence_subtotals,
                "monthly_qcr": monthly_qcr,
                "monthly_credits": monthly_credits,
                "cadence_factors": cadence_factors,
            }
        )
        if remaining_qcr is not UNSET:
            field_dict["remaining_qcr"] = remaining_qcr
        if remaining_credits is not UNSET:
            field_dict["remaining_credits"] = remaining_credits

        return field_dict

    @classmethod
    def from_dict(cls, src_dict: Mapping[str, Any]) -> Self:
        from ..models.cadence_credit_subtotal import CadenceCreditSubtotal
        from ..models.cadence_factors import CadenceFactors
        from ..models.engine_credit_estimate import EngineCreditEstimate

        d = dict(src_dict)
        engines = []
        _engines = d.pop("engines")
        for engines_item_data in _engines:
            engines_item = EngineCreditEstimate.from_dict(engines_item_data)

            engines.append(engines_item)

        cadence_subtotals = []
        _cadence_subtotals = d.pop("cadence_subtotals")
        for cadence_subtotals_item_data in _cadence_subtotals:
            cadence_subtotals_item = CadenceCreditSubtotal.from_dict(
                cadence_subtotals_item_data
            )

            cadence_subtotals.append(cadence_subtotals_item)

        monthly_qcr = d.pop("monthly_qcr")

        monthly_credits = d.pop("monthly_credits")

        cadence_factors = CadenceFactors.from_dict(d.pop("cadence_factors"))

        def _parse_remaining_qcr(data: object) -> int | None | Unset:
            if data is None:
                return data
            if isinstance(data, Unset):
                return data
            return cast(int | None | Unset, data)

        remaining_qcr = _parse_remaining_qcr(d.pop("remaining_qcr", UNSET))

        def _parse_remaining_credits(data: object) -> None | str | Unset:
            if data is None:
                return data
            if isinstance(data, Unset):
                return data
            return cast(None | str | Unset, data)

        remaining_credits = _parse_remaining_credits(d.pop("remaining_credits", UNSET))

        credit_estimate = cls(
            engines=engines,
            cadence_subtotals=cadence_subtotals,
            monthly_qcr=monthly_qcr,
            monthly_credits=monthly_credits,
            cadence_factors=cadence_factors,
            remaining_qcr=remaining_qcr,
            remaining_credits=remaining_credits,
        )

        credit_estimate.additional_properties = d
        return credit_estimate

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
