from __future__ import annotations

import datetime
from collections.abc import Mapping
from typing import Any, Self, TypeVar, cast
from uuid import UUID

from attrs import define as _attrs_define
from attrs import field as _attrs_field

from ..models.operator_credit_ledger_entry_bucket import OperatorCreditLedgerEntryBucket

T = TypeVar("T", bound="OperatorCreditLedgerEntry")


@_attrs_define
class OperatorCreditLedgerEntry:
    """
    Attributes:
        bucket (OperatorCreditLedgerEntryBucket):
        created_at (datetime.datetime):
        delta_credits (str): The same amount in credits, as an exact decimal string.
        delta_qcr (int): Quarter-credits: 4 are one credit.
        engine_tier (None | str): Engine tier of a run debit or its refund. Null for other entries, and when the debit
            named no tier.
        expires_at (datetime.datetime | None): Expiry of the credits a top-up purchase added. Null for other entries.
        id (UUID):
        reason (str):
        ref_id (None | str): A reference to what caused the entry; for `manual_adjustment` the idempotency key. Null
            when the entry names none.
        topup_allocation_id (None | UUID): The top-up purchase the entry belongs to. Null for the monthly bucket, and
            when no single purchase is recorded in this field. Some `topup_expiry` entries name the purchase in `ref_id`
            instead.
    """

    bucket: OperatorCreditLedgerEntryBucket
    created_at: datetime.datetime
    delta_credits: str
    delta_qcr: int
    engine_tier: None | str
    expires_at: datetime.datetime | None
    id: UUID
    reason: str
    ref_id: None | str
    topup_allocation_id: None | UUID
    additional_properties: dict[str, Any] = _attrs_field(init=False, factory=dict)

    def to_dict(self) -> dict[str, Any]:
        bucket = self.bucket.value

        created_at = self.created_at.isoformat()

        delta_credits = self.delta_credits

        delta_qcr = self.delta_qcr

        engine_tier: None | str
        engine_tier = self.engine_tier

        expires_at: None | str
        if isinstance(self.expires_at, datetime.datetime):
            expires_at = self.expires_at.isoformat()
        else:
            expires_at = self.expires_at

        id = str(self.id)

        reason = self.reason

        ref_id: None | str
        ref_id = self.ref_id

        topup_allocation_id: None | str
        if isinstance(self.topup_allocation_id, UUID):
            topup_allocation_id = str(self.topup_allocation_id)
        else:
            topup_allocation_id = self.topup_allocation_id

        field_dict: dict[str, Any] = {}
        field_dict.update(self.additional_properties)
        field_dict.update(
            {
                "bucket": bucket,
                "created_at": created_at,
                "delta_credits": delta_credits,
                "delta_qcr": delta_qcr,
                "engine_tier": engine_tier,
                "expires_at": expires_at,
                "id": id,
                "reason": reason,
                "ref_id": ref_id,
                "topup_allocation_id": topup_allocation_id,
            }
        )

        return field_dict

    @classmethod
    def from_dict(cls, src_dict: Mapping[str, Any]) -> Self:
        d = dict(src_dict)
        bucket = OperatorCreditLedgerEntryBucket(d.pop("bucket"))

        created_at = datetime.datetime.fromisoformat(d.pop("created_at"))

        delta_credits = d.pop("delta_credits")

        delta_qcr = d.pop("delta_qcr")

        def _parse_engine_tier(data: object) -> None | str:
            if data is None:
                return data
            return cast(None | str, data)

        engine_tier = _parse_engine_tier(d.pop("engine_tier"))

        def _parse_expires_at(data: object) -> datetime.datetime | None:
            if data is None:
                return data
            try:
                if not isinstance(data, str):
                    raise TypeError()
                expires_at_type_0 = datetime.datetime.fromisoformat(data)

                return expires_at_type_0
            except (TypeError, ValueError, AttributeError, KeyError):
                pass
            return cast(datetime.datetime | None, data)

        expires_at = _parse_expires_at(d.pop("expires_at"))

        id = UUID(d.pop("id"))

        reason = d.pop("reason")

        def _parse_ref_id(data: object) -> None | str:
            if data is None:
                return data
            return cast(None | str, data)

        ref_id = _parse_ref_id(d.pop("ref_id"))

        def _parse_topup_allocation_id(data: object) -> None | UUID:
            if data is None:
                return data
            try:
                if not isinstance(data, str):
                    raise TypeError()
                topup_allocation_id_type_0 = UUID(data)

                return topup_allocation_id_type_0
            except (TypeError, ValueError, AttributeError, KeyError):
                pass
            return cast(None | UUID, data)

        topup_allocation_id = _parse_topup_allocation_id(d.pop("topup_allocation_id"))

        operator_credit_ledger_entry = cls(
            bucket=bucket,
            created_at=created_at,
            delta_credits=delta_credits,
            delta_qcr=delta_qcr,
            engine_tier=engine_tier,
            expires_at=expires_at,
            id=id,
            reason=reason,
            ref_id=ref_id,
            topup_allocation_id=topup_allocation_id,
        )

        operator_credit_ledger_entry.additional_properties = d
        return operator_credit_ledger_entry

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
