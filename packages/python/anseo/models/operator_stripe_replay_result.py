from __future__ import annotations

from collections.abc import Mapping
from typing import TYPE_CHECKING, Any, Self, TypeVar

from attrs import define as _attrs_define
from attrs import field as _attrs_field

if TYPE_CHECKING:
    from ..models.operator_stripe_event import OperatorStripeEvent
    from ..models.operator_stripe_replay_result_replay import (
        OperatorStripeReplayResultReplay,
    )


T = TypeVar("T", bound="OperatorStripeReplayResult")


@_attrs_define
class OperatorStripeReplayResult:
    """
    Attributes:
        event (OperatorStripeEvent):
        replay (OperatorStripeReplayResultReplay):
    """

    event: OperatorStripeEvent
    replay: OperatorStripeReplayResultReplay
    additional_properties: dict[str, Any] = _attrs_field(init=False, factory=dict)

    def to_dict(self) -> dict[str, Any]:
        event = self.event.to_dict()

        replay = self.replay.to_dict()

        field_dict: dict[str, Any] = {}
        field_dict.update(self.additional_properties)
        field_dict.update(
            {
                "event": event,
                "replay": replay,
            }
        )

        return field_dict

    @classmethod
    def from_dict(cls, src_dict: Mapping[str, Any]) -> Self:
        from ..models.operator_stripe_event import OperatorStripeEvent
        from ..models.operator_stripe_replay_result_replay import (
            OperatorStripeReplayResultReplay,
        )

        d = dict(src_dict)
        event = OperatorStripeEvent.from_dict(d.pop("event"))

        replay = OperatorStripeReplayResultReplay.from_dict(d.pop("replay"))

        operator_stripe_replay_result = cls(
            event=event,
            replay=replay,
        )

        operator_stripe_replay_result.additional_properties = d
        return operator_stripe_replay_result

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
