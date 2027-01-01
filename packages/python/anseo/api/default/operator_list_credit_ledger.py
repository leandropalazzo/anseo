import datetime
from http import HTTPStatus
from typing import Any, cast
from urllib.parse import quote
from uuid import UUID

import httpx

from ... import errors
from ...client import AuthenticatedClient, Client
from ...models.error import Error
from ...models.operator_credit_ledger_page import OperatorCreditLedgerPage
from ...models.operator_list_credit_ledger_bucket import OperatorListCreditLedgerBucket
from ...types import UNSET, Response, Unset


def _get_kwargs(
    org_id: UUID,
    *,
    bucket: OperatorListCreditLedgerBucket | Unset = UNSET,
    reason: str | Unset = UNSET,
    from_: datetime.datetime | Unset = UNSET,
    to: datetime.datetime | Unset = UNSET,
    limit: int | Unset = 50,
    cursor: str | Unset = UNSET,
    x_anseo_operator_actor: str,
) -> dict[str, Any]:
    headers: dict[str, Any] = {}
    headers["X-Anseo-Operator-Actor"] = x_anseo_operator_actor

    params: dict[str, Any] = {}

    json_bucket: str | Unset = UNSET
    if not isinstance(bucket, Unset):
        json_bucket = bucket.value

    params["bucket"] = json_bucket

    params["reason"] = reason

    json_from_: str | Unset = UNSET
    if not isinstance(from_, Unset):
        json_from_ = from_.isoformat()
    params["from"] = json_from_

    json_to: str | Unset = UNSET
    if not isinstance(to, Unset):
        json_to = to.isoformat()
    params["to"] = json_to

    params["limit"] = limit

    params["cursor"] = cursor

    params = {k: v for k, v in params.items() if v is not UNSET and v is not None}

    _kwargs: dict[str, Any] = {
        "method": "get",
        "url": "/v1/operator/credits/orgs/{org_id}/ledger".format(
            org_id=quote(str(org_id), safe=""),
        ),
        "params": params,
    }

    _kwargs["headers"] = headers
    return _kwargs


def _parse_response(
    *, client: AuthenticatedClient | Client, response: httpx.Response
) -> Any | Error | OperatorCreditLedgerPage | None:
    if response.status_code == 200:
        response_200 = OperatorCreditLedgerPage.from_dict(response.json())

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
) -> Response[Any | Error | OperatorCreditLedgerPage]:
    return Response(
        status_code=HTTPStatus(response.status_code),
        content=response.content,
        headers=response.headers,
        parsed=_parse_response(client=client, response=response),
    )


def sync_detailed(
    org_id: UUID,
    *,
    client: AuthenticatedClient | Client,
    bucket: OperatorListCreditLedgerBucket | Unset = UNSET,
    reason: str | Unset = UNSET,
    from_: datetime.datetime | Unset = UNSET,
    to: datetime.datetime | Unset = UNSET,
    limit: int | Unset = 50,
    cursor: str | Unset = UNSET,
    x_anseo_operator_actor: str,
) -> Response[Any | Error | OperatorCreditLedgerPage]:
    """Run Credit ledger of one organization, newest first. Each page read gets an audit event.

     Needs the operator key (ANSEO_OPERATOR_API_KEY) in X-Anseo-API-Key. The 401 for a missing key and
    the 403 for any other key have an empty body. On a hosted deployment a bearer token sent together
    with the key is a 400 `mixed_credentials`, with `detail` instead of `message`.

    Args:
        org_id (UUID):
        bucket (OperatorListCreditLedgerBucket | Unset):
        reason (str | Unset):
        from_ (datetime.datetime | Unset):
        to (datetime.datetime | Unset):
        limit (int | Unset):  Default: 50.
        cursor (str | Unset):
        x_anseo_operator_actor (str):

    Raises:
        errors.UnexpectedStatus: If the server returns an undocumented status code and Client.raise_on_unexpected_status is True.
        httpx.TimeoutException: If the request takes longer than Client.timeout.

    Returns:
        Response[Any | Error | OperatorCreditLedgerPage]
    """

    kwargs = _get_kwargs(
        org_id=org_id,
        bucket=bucket,
        reason=reason,
        from_=from_,
        to=to,
        limit=limit,
        cursor=cursor,
        x_anseo_operator_actor=x_anseo_operator_actor,
    )

    response = client.get_httpx_client().request(
        **kwargs,
    )

    return _build_response(client=client, response=response)


def sync(
    org_id: UUID,
    *,
    client: AuthenticatedClient | Client,
    bucket: OperatorListCreditLedgerBucket | Unset = UNSET,
    reason: str | Unset = UNSET,
    from_: datetime.datetime | Unset = UNSET,
    to: datetime.datetime | Unset = UNSET,
    limit: int | Unset = 50,
    cursor: str | Unset = UNSET,
    x_anseo_operator_actor: str,
) -> Any | Error | OperatorCreditLedgerPage | None:
    """Run Credit ledger of one organization, newest first. Each page read gets an audit event.

     Needs the operator key (ANSEO_OPERATOR_API_KEY) in X-Anseo-API-Key. The 401 for a missing key and
    the 403 for any other key have an empty body. On a hosted deployment a bearer token sent together
    with the key is a 400 `mixed_credentials`, with `detail` instead of `message`.

    Args:
        org_id (UUID):
        bucket (OperatorListCreditLedgerBucket | Unset):
        reason (str | Unset):
        from_ (datetime.datetime | Unset):
        to (datetime.datetime | Unset):
        limit (int | Unset):  Default: 50.
        cursor (str | Unset):
        x_anseo_operator_actor (str):

    Raises:
        errors.UnexpectedStatus: If the server returns an undocumented status code and Client.raise_on_unexpected_status is True.
        httpx.TimeoutException: If the request takes longer than Client.timeout.

    Returns:
        Any | Error | OperatorCreditLedgerPage
    """

    return sync_detailed(
        org_id=org_id,
        client=client,
        bucket=bucket,
        reason=reason,
        from_=from_,
        to=to,
        limit=limit,
        cursor=cursor,
        x_anseo_operator_actor=x_anseo_operator_actor,
    ).parsed


async def asyncio_detailed(
    org_id: UUID,
    *,
    client: AuthenticatedClient | Client,
    bucket: OperatorListCreditLedgerBucket | Unset = UNSET,
    reason: str | Unset = UNSET,
    from_: datetime.datetime | Unset = UNSET,
    to: datetime.datetime | Unset = UNSET,
    limit: int | Unset = 50,
    cursor: str | Unset = UNSET,
    x_anseo_operator_actor: str,
) -> Response[Any | Error | OperatorCreditLedgerPage]:
    """Run Credit ledger of one organization, newest first. Each page read gets an audit event.

     Needs the operator key (ANSEO_OPERATOR_API_KEY) in X-Anseo-API-Key. The 401 for a missing key and
    the 403 for any other key have an empty body. On a hosted deployment a bearer token sent together
    with the key is a 400 `mixed_credentials`, with `detail` instead of `message`.

    Args:
        org_id (UUID):
        bucket (OperatorListCreditLedgerBucket | Unset):
        reason (str | Unset):
        from_ (datetime.datetime | Unset):
        to (datetime.datetime | Unset):
        limit (int | Unset):  Default: 50.
        cursor (str | Unset):
        x_anseo_operator_actor (str):

    Raises:
        errors.UnexpectedStatus: If the server returns an undocumented status code and Client.raise_on_unexpected_status is True.
        httpx.TimeoutException: If the request takes longer than Client.timeout.

    Returns:
        Response[Any | Error | OperatorCreditLedgerPage]
    """

    kwargs = _get_kwargs(
        org_id=org_id,
        bucket=bucket,
        reason=reason,
        from_=from_,
        to=to,
        limit=limit,
        cursor=cursor,
        x_anseo_operator_actor=x_anseo_operator_actor,
    )

    response = await client.get_async_httpx_client().request(**kwargs)

    return _build_response(client=client, response=response)


async def asyncio(
    org_id: UUID,
    *,
    client: AuthenticatedClient | Client,
    bucket: OperatorListCreditLedgerBucket | Unset = UNSET,
    reason: str | Unset = UNSET,
    from_: datetime.datetime | Unset = UNSET,
    to: datetime.datetime | Unset = UNSET,
    limit: int | Unset = 50,
    cursor: str | Unset = UNSET,
    x_anseo_operator_actor: str,
) -> Any | Error | OperatorCreditLedgerPage | None:
    """Run Credit ledger of one organization, newest first. Each page read gets an audit event.

     Needs the operator key (ANSEO_OPERATOR_API_KEY) in X-Anseo-API-Key. The 401 for a missing key and
    the 403 for any other key have an empty body. On a hosted deployment a bearer token sent together
    with the key is a 400 `mixed_credentials`, with `detail` instead of `message`.

    Args:
        org_id (UUID):
        bucket (OperatorListCreditLedgerBucket | Unset):
        reason (str | Unset):
        from_ (datetime.datetime | Unset):
        to (datetime.datetime | Unset):
        limit (int | Unset):  Default: 50.
        cursor (str | Unset):
        x_anseo_operator_actor (str):

    Raises:
        errors.UnexpectedStatus: If the server returns an undocumented status code and Client.raise_on_unexpected_status is True.
        httpx.TimeoutException: If the request takes longer than Client.timeout.

    Returns:
        Any | Error | OperatorCreditLedgerPage
    """

    return (
        await asyncio_detailed(
            org_id=org_id,
            client=client,
            bucket=bucket,
            reason=reason,
            from_=from_,
            to=to,
            limit=limit,
            cursor=cursor,
            x_anseo_operator_actor=x_anseo_operator_actor,
        )
    ).parsed
