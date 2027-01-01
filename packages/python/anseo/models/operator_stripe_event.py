from __future__ import annotations

import datetime
from collections.abc import Mapping
from typing import Any, Self, TypeVar, cast
from uuid import UUID

from attrs import define as _attrs_define
from attrs import field as _attrs_field

from ..models.operator_stripe_event_outcome import OperatorStripeEventOutcome
from ..models.operator_stripe_event_source import OperatorStripeEventSource

T = TypeVar("T", bound="OperatorStripeEvent")


@_attrs_define
class OperatorStripeEvent:
    """
    Attributes:
        duplicate_count (int):
        event_id (str):
        event_type (str):
        failure_reason (None | str): A fixed code for `failed`, `ignored_stale` and `ignored_unhandled`. Null for the
            other outcomes.
        org_id (None | UUID): The organization recorded for the event. Null when no attempt resolved one, or when no
            result that names one is recorded.
        outcome (OperatorStripeEventOutcome): `received` means that no result is recorded: the attempt is running, was
            interrupted, or its result could not be written.
        received_at (datetime.datetime): When the first logged delivery was recorded. Later deliveries do not change it.
        replay_count (int):
        replayable (bool): The event type has a handler and the stored payload holds everything processing reads. An
            `ignored_unhandled` event is not replayed even so.
        source (OperatorStripeEventSource): The webhook route whose rules a replay follows: `/v1/webhooks/stripe` or the
            one with the organization in its path. It is the route of the last logged delivery that started before the
            outcome was `processed` or `ignored_stale`.
        updated_at (datetime.datetime):
    """

    duplicate_count: int
    event_id: str
    event_type: str
    failure_reason: None | str
    org_id: None | UUID
    outcome: OperatorStripeEventOutcome
    received_at: datetime.datetime
    replay_count: int
    replayable: bool
    source: OperatorStripeEventSource
    updated_at: datetime.datetime
    additional_properties: dict[str, Any] = _attrs_field(init=False, factory=dict)

    def to_dict(self) -> dict[str, Any]:
        duplicate_count = self.duplicate_count

        event_id = self.event_id

        event_type = self.event_type

        failure_reason: None | str
        failure_reason = self.failure_reason

        org_id: None | str
        if isinstance(self.org_id, UUID):
            org_id = str(self.org_id)
        else:
            org_id = self.org_id

        outcome = self.outcome.value

        received_at = self.received_at.isoformat()

        replay_count = self.replay_count

        replayable = self.replayable

        source = self.source.value

        updated_at = self.updated_at.isoformat()

        field_dict: dict[str, Any] = {}
        field_dict.update(self.additional_properties)
        field_dict.update(
            {
                "duplicate_count": duplicate_count,
                "event_id": event_id,
                "event_type": event_type,
                "failure_reason": failure_reason,
                "org_id": org_id,
                "outcome": outcome,
                "received_at": received_at,
                "replay_count": replay_count,
                "replayable": replayable,
                "source": source,
                "updated_at": updated_at,
            }
        )

        return field_dict

    @classmethod
    def from_dict(cls, src_dict: Mapping[str, Any]) -> Self:
        d = dict(src_dict)
        duplicate_count = d.pop("duplicate_count")

        event_id = d.pop("event_id")

        event_type = d.pop("event_type")

        def _parse_failure_reason(data: object) -> None | str:
            if data is None:
                return data
            return cast(None | str, data)

        failure_reason = _parse_failure_reason(d.pop("failure_reason"))

        def _parse_org_id(data: object) -> None | UUID:
            if data is None:
                return data
            try:
                if not isinstance(data, str):
                    raise TypeError()
                org_id_type_0 = UUID(data)

                return org_id_type_0
            except (TypeError, ValueError, AttributeError, KeyError):
                pass
            return cast(None | UUID, data)

        org_id = _parse_org_id(d.pop("org_id"))

        outcome = OperatorStripeEventOutcome(d.pop("outcome"))

        received_at = datetime.datetime.fromisoformat(d.pop("received_at"))

        replay_count = d.pop("replay_count")

        replayable = d.pop("replayable")

        source = OperatorStripeEventSource(d.pop("source"))

        updated_at = datetime.datetime.fromisoformat(d.pop("updated_at"))

        operator_stripe_event = cls(
            duplicate_count=duplicate_count,
            event_id=event_id,
            event_type=event_type,
            failure_reason=failure_reason,
            org_id=org_id,
            outcome=outcome,
            received_at=received_at,
            replay_count=replay_count,
            replayable=replayable,
            source=source,
            updated_at=updated_at,
        )

        operator_stripe_event.additional_properties = d
        return operator_stripe_event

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
