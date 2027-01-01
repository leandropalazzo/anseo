from __future__ import annotations

import datetime
from collections.abc import Mapping
from typing import TYPE_CHECKING, Any, Self, TypeVar, cast
from uuid import UUID

from attrs import define as _attrs_define
from attrs import field as _attrs_field

from ..models.operator_org_credits_plan import OperatorOrgCreditsPlan

if TYPE_CHECKING:
    from ..models.operator_topup_bucket import OperatorTopupBucket


T = TypeVar("T", bound="OperatorOrgCredits")


@_attrs_define
class OperatorOrgCredits:
    """
    Attributes:
        monthly_allowance_credits (None | str): The plan's monthly allowance in credits. Null means unlimited.
        monthly_allowance_qcr (int | None): The plan's monthly allowance in quarter-credits. Null means unlimited.
        monthly_remaining_credits (str): The same amount in credits, as an exact decimal string.
        monthly_remaining_qcr (int): Quarter-credits: 4 are one credit.
        monthly_reset_at (datetime.datetime | None): Null when the organization has no balance yet.
        name (str):
        org_id (UUID):
        plan (OperatorOrgCreditsPlan):
        slug (str):
        topup_buckets (list[OperatorTopupBucket]): Unexpired purchases, soonest expiry first.
        topup_remaining_credits (str): The same amount in credits, as an exact decimal string.
        topup_remaining_qcr (int): Quarter-credits: 4 are one credit.
    """

    monthly_allowance_credits: None | str
    monthly_allowance_qcr: int | None
    monthly_remaining_credits: str
    monthly_remaining_qcr: int
    monthly_reset_at: datetime.datetime | None
    name: str
    org_id: UUID
    plan: OperatorOrgCreditsPlan
    slug: str
    topup_buckets: list[OperatorTopupBucket]
    topup_remaining_credits: str
    topup_remaining_qcr: int
    additional_properties: dict[str, Any] = _attrs_field(init=False, factory=dict)

    def to_dict(self) -> dict[str, Any]:
        monthly_allowance_credits: None | str
        monthly_allowance_credits = self.monthly_allowance_credits

        monthly_allowance_qcr: int | None
        monthly_allowance_qcr = self.monthly_allowance_qcr

        monthly_remaining_credits = self.monthly_remaining_credits

        monthly_remaining_qcr = self.monthly_remaining_qcr

        monthly_reset_at: None | str
        if isinstance(self.monthly_reset_at, datetime.datetime):
            monthly_reset_at = self.monthly_reset_at.isoformat()
        else:
            monthly_reset_at = self.monthly_reset_at

        name = self.name

        org_id = str(self.org_id)

        plan = self.plan.value

        slug = self.slug

        topup_buckets = []
        for topup_buckets_item_data in self.topup_buckets:
            topup_buckets_item = topup_buckets_item_data.to_dict()
            topup_buckets.append(topup_buckets_item)

        topup_remaining_credits = self.topup_remaining_credits

        topup_remaining_qcr = self.topup_remaining_qcr

        field_dict: dict[str, Any] = {}
        field_dict.update(self.additional_properties)
        field_dict.update(
            {
                "monthly_allowance_credits": monthly_allowance_credits,
                "monthly_allowance_qcr": monthly_allowance_qcr,
                "monthly_remaining_credits": monthly_remaining_credits,
                "monthly_remaining_qcr": monthly_remaining_qcr,
                "monthly_reset_at": monthly_reset_at,
                "name": name,
                "org_id": org_id,
                "plan": plan,
                "slug": slug,
                "topup_buckets": topup_buckets,
                "topup_remaining_credits": topup_remaining_credits,
                "topup_remaining_qcr": topup_remaining_qcr,
            }
        )

        return field_dict

    @classmethod
    def from_dict(cls, src_dict: Mapping[str, Any]) -> Self:
        from ..models.operator_topup_bucket import OperatorTopupBucket

        d = dict(src_dict)

        def _parse_monthly_allowance_credits(data: object) -> None | str:
            if data is None:
                return data
            return cast(None | str, data)

        monthly_allowance_credits = _parse_monthly_allowance_credits(
            d.pop("monthly_allowance_credits")
        )

        def _parse_monthly_allowance_qcr(data: object) -> int | None:
            if data is None:
                return data
            return cast(int | None, data)

        monthly_allowance_qcr = _parse_monthly_allowance_qcr(
            d.pop("monthly_allowance_qcr")
        )

        monthly_remaining_credits = d.pop("monthly_remaining_credits")

        monthly_remaining_qcr = d.pop("monthly_remaining_qcr")

        def _parse_monthly_reset_at(data: object) -> datetime.datetime | None:
            if data is None:
                return data
            try:
                if not isinstance(data, str):
                    raise TypeError()
                monthly_reset_at_type_0 = datetime.datetime.fromisoformat(data)

                return monthly_reset_at_type_0
            except (TypeError, ValueError, AttributeError, KeyError):
                pass
            return cast(datetime.datetime | None, data)

        monthly_reset_at = _parse_monthly_reset_at(d.pop("monthly_reset_at"))

        name = d.pop("name")

        org_id = UUID(d.pop("org_id"))

        plan = OperatorOrgCreditsPlan(d.pop("plan"))

        slug = d.pop("slug")

        topup_buckets = []
        _topup_buckets = d.pop("topup_buckets")
        for topup_buckets_item_data in _topup_buckets:
            topup_buckets_item = OperatorTopupBucket.from_dict(topup_buckets_item_data)

            topup_buckets.append(topup_buckets_item)

        topup_remaining_credits = d.pop("topup_remaining_credits")

        topup_remaining_qcr = d.pop("topup_remaining_qcr")

        operator_org_credits = cls(
            monthly_allowance_credits=monthly_allowance_credits,
            monthly_allowance_qcr=monthly_allowance_qcr,
            monthly_remaining_credits=monthly_remaining_credits,
            monthly_remaining_qcr=monthly_remaining_qcr,
            monthly_reset_at=monthly_reset_at,
            name=name,
            org_id=org_id,
            plan=plan,
            slug=slug,
            topup_buckets=topup_buckets,
            topup_remaining_credits=topup_remaining_credits,
            topup_remaining_qcr=topup_remaining_qcr,
        )

        operator_org_credits.additional_properties = d
        return operator_org_credits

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
