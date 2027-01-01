from __future__ import annotations

from collections.abc import Mapping
from typing import TYPE_CHECKING, Any, Self, TypeVar

from attrs import define as _attrs_define
from attrs import field as _attrs_field

if TYPE_CHECKING:
    from ..models.operator_stripe_event import OperatorStripeEvent
    from ..models.operator_stripe_event_attempt import OperatorStripeEventAttempt
    from ..models.operator_stripe_event_detail_payload import (
        OperatorStripeEventDetailPayload,
    )


T = TypeVar("T", bound="OperatorStripeEventDetail")


@_attrs_define
class OperatorStripeEventDetail:
    """
    Attributes:
        attempts (list[OperatorStripeEventAttempt]): Newest first, at most 200.
        attempts_truncated (bool):
        event (OperatorStripeEvent):
        payload (OperatorStripeEventDetailPayload): The stored part of the event: fields from an allow-list. For an
            event type without a handler only the id, type and time.
    """

    attempts: list[OperatorStripeEventAttempt]
    attempts_truncated: bool
    event: OperatorStripeEvent
    payload: OperatorStripeEventDetailPayload
    additional_properties: dict[str, Any] = _attrs_field(init=False, factory=dict)

    def to_dict(self) -> dict[str, Any]:
        attempts = []
        for attempts_item_data in self.attempts:
            attempts_item = attempts_item_data.to_dict()
            attempts.append(attempts_item)

        attempts_truncated = self.attempts_truncated

        event = self.event.to_dict()

        payload = self.payload.to_dict()

        field_dict: dict[str, Any] = {}
        field_dict.update(self.additional_properties)
        field_dict.update(
            {
                "attempts": attempts,
                "attempts_truncated": attempts_truncated,
                "event": event,
                "payload": payload,
            }
        )

        return field_dict

    @classmethod
    def from_dict(cls, src_dict: Mapping[str, Any]) -> Self:
        from ..models.operator_stripe_event import OperatorStripeEvent
        from ..models.operator_stripe_event_attempt import OperatorStripeEventAttempt
        from ..models.operator_stripe_event_detail_payload import (
            OperatorStripeEventDetailPayload,
        )

        d = dict(src_dict)
        attempts = []
        _attempts = d.pop("attempts")
        for attempts_item_data in _attempts:
            attempts_item = OperatorStripeEventAttempt.from_dict(attempts_item_data)

            attempts.append(attempts_item)

        attempts_truncated = d.pop("attempts_truncated")

        event = OperatorStripeEvent.from_dict(d.pop("event"))

        payload = OperatorStripeEventDetailPayload.from_dict(d.pop("payload"))

        operator_stripe_event_detail = cls(
            attempts=attempts,
            attempts_truncated=attempts_truncated,
            event=event,
            payload=payload,
        )

        operator_stripe_event_detail.additional_properties = d
        return operator_stripe_event_detail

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
