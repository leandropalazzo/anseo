from http import HTTPStatus
from typing import Any, cast
from urllib.parse import quote

import httpx

from ... import errors
from ...client import AuthenticatedClient, Client
from ...models.error import Error
from ...models.operator_stripe_replay_request import OperatorStripeReplayRequest
from ...models.operator_stripe_replay_result import OperatorStripeReplayResult
from ...types import Response


def _get_kwargs(
    event_id: str,
    *,
    body: OperatorStripeReplayRequest,
    x_anseo_operator_actor: str,
) -> dict[str, Any]:
    headers: dict[str, Any] = {}
    headers["X-Anseo-Operator-Actor"] = x_anseo_operator_actor

    _kwargs: dict[str, Any] = {
        "method": "post",
        "url": "/v1/operator/stripe/events/{event_id}/replay".format(
            event_id=quote(str(event_id), safe=""),
        ),
    }

    _kwargs["json"] = body.to_dict()

    headers["Content-Type"] = "application/json"

    _kwargs["headers"] = headers
    return _kwargs


def _parse_response(
    *, client: AuthenticatedClient | Client, response: httpx.Response
) -> Any | Error | OperatorStripeReplayResult | None:
    if response.status_code == 200:
        response_200 = OperatorStripeReplayResult.from_dict(response.json())

        return response_200

    if response.status_code == 400:
        response_400 = Error.from_dict(response.json())

        return response_400

    if response.status_code == 401:
        response_401 = cast(Any, None)
        return response_401

    if response.status_code == 403:
        response_403 = cast(Any, None)
        return response_403

    if response.status_code == 404:
        response_404 = Error.from_dict(response.json())

        return response_404

    if response.status_code == 409:
        response_409 = Error.from_dict(response.json())

        return response_409

    if response.status_code == 413:
        response_413 = Error.from_dict(response.json())

        return response_413

    if response.status_code == 415:
        response_415 = Error.from_dict(response.json())

        return response_415

    if response.status_code == 422:
        response_422 = Error.from_dict(response.json())

        return response_422

    if response.status_code == 500:
        response_500 = Error.from_dict(response.json())

        return response_500

    if response.status_code == 503:
        response_503 = cast(Any, None)
        return response_503

    if client.raise_on_unexpected_status:
        raise errors.UnexpectedStatus(response.status_code, response.content)
    else:
        return None


def _build_response(
    *, client: AuthenticatedClient | Client, response: httpx.Response
) -> Response[Any | Error | OperatorStripeReplayResult]:
    return Response(
        status_code=HTTPStatus(response.status_code),
        content=response.content,
        headers=response.headers,
        parsed=_parse_response(client=client, response=response),
    )


def sync_detailed(
    event_id: str,
    *,
    client: AuthenticatedClient | Client,
    body: OperatorStripeReplayRequest,
    x_anseo_operator_actor: str,
) -> Response[Any | Error | OperatorStripeReplayResult]:
    """Process a logged Stripe event again, with the code of the webhook routes. An event that was handled
    before, applied or skipped as `ignored_stale`, grants nothing: it is a `duplicate`, or `failed` when
    something goes wrong before the duplicate test is done.

     Needs the operator key (ANSEO_OPERATOR_API_KEY) in X-Anseo-API-Key. The 401 for a missing key and
    the 403 for any other key have an empty body. On a hosted deployment a bearer token sent together
    with the key is a 400 `mixed_credentials`, with `detail` instead of `message`.

    Args:
        event_id (str):
        x_anseo_operator_actor (str):
        body (OperatorStripeReplayRequest):

    Raises:
        errors.UnexpectedStatus: If the server returns an undocumented status code and Client.raise_on_unexpected_status is True.
        httpx.TimeoutException: If the request takes longer than Client.timeout.

    Returns:
        Response[Any | Error | OperatorStripeReplayResult]
    """

    kwargs = _get_kwargs(
        event_id=event_id,
        body=body,
        x_anseo_operator_actor=x_anseo_operator_actor,
    )

    response = client.get_httpx_client().request(
        **kwargs,
    )

    return _build_response(client=client, response=response)


def sync(
    event_id: str,
    *,
    client: AuthenticatedClient | Client,
    body: OperatorStripeReplayRequest,
    x_anseo_operator_actor: str,
) -> Any | Error | OperatorStripeReplayResult | None:
    """Process a logged Stripe event again, with the code of the webhook routes. An event that was handled
    before, applied or skipped as `ignored_stale`, grants nothing: it is a `duplicate`, or `failed` when
    something goes wrong before the duplicate test is done.

     Needs the operator key (ANSEO_OPERATOR_API_KEY) in X-Anseo-API-Key. The 401 for a missing key and
    the 403 for any other key have an empty body. On a hosted deployment a bearer token sent together
    with the key is a 400 `mixed_credentials`, with `detail` instead of `message`.

    Args:
        event_id (str):
        x_anseo_operator_actor (str):
        body (OperatorStripeReplayRequest):

    Raises:
        errors.UnexpectedStatus: If the server returns an undocumented status code and Client.raise_on_unexpected_status is True.
        httpx.TimeoutException: If the request takes longer than Client.timeout.

    Returns:
        Any | Error | OperatorStripeReplayResult
    """

    return sync_detailed(
        event_id=event_id,
        client=client,
        body=body,
        x_anseo_operator_actor=x_anseo_operator_actor,
    ).parsed


async def asyncio_detailed(
    event_id: str,
    *,
    client: AuthenticatedClient | Client,
    body: OperatorStripeReplayRequest,
    x_anseo_operator_actor: str,
) -> Response[Any | Error | OperatorStripeReplayResult]:
    """Process a logged Stripe event again, with the code of the webhook routes. An event that was handled
    before, applied or skipped as `ignored_stale`, grants nothing: it is a `duplicate`, or `failed` when
    something goes wrong before the duplicate test is done.

     Needs the operator key (ANSEO_OPERATOR_API_KEY) in X-Anseo-API-Key. The 401 for a missing key and
    the 403 for any other key have an empty body. On a hosted deployment a bearer token sent together
    with the key is a 400 `mixed_credentials`, with `detail` instead of `message`.

    Args:
        event_id (str):
        x_anseo_operator_actor (str):
        body (OperatorStripeReplayRequest):

    Raises:
        errors.UnexpectedStatus: If the server returns an undocumented status code and Client.raise_on_unexpected_status is True.
        httpx.TimeoutException: If the request takes longer than Client.timeout.

    Returns:
        Response[Any | Error | OperatorStripeReplayResult]
    """

    kwargs = _get_kwargs(
        event_id=event_id,
        body=body,
        x_anseo_operator_actor=x_anseo_operator_actor,
    )

    response = await client.get_async_httpx_client().request(**kwargs)

    return _build_response(client=client, response=response)


async def asyncio(
    event_id: str,
    *,
    client: AuthenticatedClient | Client,
    body: OperatorStripeReplayRequest,
    x_anseo_operator_actor: str,
) -> Any | Error | OperatorStripeReplayResult | None:
    """Process a logged Stripe event again, with the code of the webhook routes. An event that was handled
    before, applied or skipped as `ignored_stale`, grants nothing: it is a `duplicate`, or `failed` when
    something goes wrong before the duplicate test is done.

     Needs the operator key (ANSEO_OPERATOR_API_KEY) in X-Anseo-API-Key. The 401 for a missing key and
    the 403 for any other key have an empty body. On a hosted deployment a bearer token sent together
    with the key is a 400 `mixed_credentials`, with `detail` instead of `message`.

    Args:
        event_id (str):
        x_anseo_operator_actor (str):
        body (OperatorStripeReplayRequest):

    Raises:
        errors.UnexpectedStatus: If the server returns an undocumented status code and Client.raise_on_unexpected_status is True.
        httpx.TimeoutException: If the request takes longer than Client.timeout.

    Returns:
        Any | Error | OperatorStripeReplayResult
    """

    return (
        await asyncio_detailed(
            event_id=event_id,
            client=client,
            body=body,
            x_anseo_operator_actor=x_anseo_operator_actor,
        )
    ).parsed
