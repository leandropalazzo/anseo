from http import HTTPStatus
from typing import Any
from urllib.parse import quote

import httpx

from ... import errors
from ...client import AuthenticatedClient, Client
from ...models.analytics_parameter_error import AnalyticsParameterError
from ...models.analytics_run_request import AnalyticsRunRequest
from ...models.error import Error
from ...models.widget_spec import WidgetSpec
from ...types import UNSET, Response, Unset


def _get_kwargs(
    recipe_id: str,
    *,
    body: AnalyticsRunRequest,
    x_anseo_project: str | Unset = UNSET,
) -> dict[str, Any]:
    headers: dict[str, Any] = {}
    if not isinstance(x_anseo_project, Unset):
        headers["X-Anseo-Project"] = x_anseo_project

    _kwargs: dict[str, Any] = {
        "method": "post",
        "url": "/v1/analytics/recipes/{recipe_id}/run".format(
            recipe_id=quote(str(recipe_id), safe=""),
        ),
    }

    _kwargs["json"] = body.to_dict()

    headers["Content-Type"] = "application/json"

    _kwargs["headers"] = headers
    return _kwargs


def _parse_response(
    *, client: AuthenticatedClient | Client, response: httpx.Response
) -> AnalyticsParameterError | Error | WidgetSpec | None:
    if response.status_code == 200:
        response_200 = WidgetSpec.from_dict(response.json())

        return response_200

    if response.status_code == 400:
        response_400 = AnalyticsParameterError.from_dict(response.json())

        return response_400

    if response.status_code == 401:
        response_401 = Error.from_dict(response.json())

        return response_401

    if response.status_code == 403:
        response_403 = Error.from_dict(response.json())

        return response_403

    if response.status_code == 404:
        response_404 = Error.from_dict(response.json())

        return response_404

    if response.status_code == 422:
        response_422 = Error.from_dict(response.json())

        return response_422

    if response.status_code == 500:
        response_500 = Error.from_dict(response.json())

        return response_500

    if response.status_code == 503:
        response_503 = Error.from_dict(response.json())

        return response_503

    if client.raise_on_unexpected_status:
        raise errors.UnexpectedStatus(response.status_code, response.content)
    else:
        return None


def _build_response(
    *, client: AuthenticatedClient | Client, response: httpx.Response
) -> Response[AnalyticsParameterError | Error | WidgetSpec]:
    return Response(
        status_code=HTTPStatus(response.status_code),
        content=response.content,
        headers=response.headers,
        parsed=_parse_response(client=client, response=response),
    )


def sync_detailed(
    recipe_id: str,
    *,
    client: AuthenticatedClient | Client,
    body: AnalyticsRunRequest,
    x_anseo_project: str | Unset = UNSET,
) -> Response[AnalyticsParameterError | Error | WidgetSpec]:
    """Run a governed recipe. No LLM call, no Run Credits.

     Also served at `/api/v1/analytics/recipes/{recipe_id}/run` with identical authentication and
    schemas.

    Args:
        recipe_id (str):
        x_anseo_project (str | Unset):
        body (AnalyticsRunRequest):

    Raises:
        errors.UnexpectedStatus: If the server returns an undocumented status code and Client.raise_on_unexpected_status is True.
        httpx.TimeoutException: If the request takes longer than Client.timeout.

    Returns:
        Response[AnalyticsParameterError | Error | WidgetSpec]
    """

    kwargs = _get_kwargs(
        recipe_id=recipe_id,
        body=body,
        x_anseo_project=x_anseo_project,
    )

    response = client.get_httpx_client().request(
        **kwargs,
    )

    return _build_response(client=client, response=response)


def sync(
    recipe_id: str,
    *,
    client: AuthenticatedClient | Client,
    body: AnalyticsRunRequest,
    x_anseo_project: str | Unset = UNSET,
) -> AnalyticsParameterError | Error | WidgetSpec | None:
    """Run a governed recipe. No LLM call, no Run Credits.

     Also served at `/api/v1/analytics/recipes/{recipe_id}/run` with identical authentication and
    schemas.

    Args:
        recipe_id (str):
        x_anseo_project (str | Unset):
        body (AnalyticsRunRequest):

    Raises:
        errors.UnexpectedStatus: If the server returns an undocumented status code and Client.raise_on_unexpected_status is True.
        httpx.TimeoutException: If the request takes longer than Client.timeout.

    Returns:
        AnalyticsParameterError | Error | WidgetSpec
    """

    return sync_detailed(
        recipe_id=recipe_id,
        client=client,
        body=body,
        x_anseo_project=x_anseo_project,
    ).parsed


async def asyncio_detailed(
    recipe_id: str,
    *,
    client: AuthenticatedClient | Client,
    body: AnalyticsRunRequest,
    x_anseo_project: str | Unset = UNSET,
) -> Response[AnalyticsParameterError | Error | WidgetSpec]:
    """Run a governed recipe. No LLM call, no Run Credits.

     Also served at `/api/v1/analytics/recipes/{recipe_id}/run` with identical authentication and
    schemas.

    Args:
        recipe_id (str):
        x_anseo_project (str | Unset):
        body (AnalyticsRunRequest):

    Raises:
        errors.UnexpectedStatus: If the server returns an undocumented status code and Client.raise_on_unexpected_status is True.
        httpx.TimeoutException: If the request takes longer than Client.timeout.

    Returns:
        Response[AnalyticsParameterError | Error | WidgetSpec]
    """

    kwargs = _get_kwargs(
        recipe_id=recipe_id,
        body=body,
        x_anseo_project=x_anseo_project,
    )

    response = await client.get_async_httpx_client().request(**kwargs)

    return _build_response(client=client, response=response)


async def asyncio(
    recipe_id: str,
    *,
    client: AuthenticatedClient | Client,
    body: AnalyticsRunRequest,
    x_anseo_project: str | Unset = UNSET,
) -> AnalyticsParameterError | Error | WidgetSpec | None:
    """Run a governed recipe. No LLM call, no Run Credits.

     Also served at `/api/v1/analytics/recipes/{recipe_id}/run` with identical authentication and
    schemas.

    Args:
        recipe_id (str):
        x_anseo_project (str | Unset):
        body (AnalyticsRunRequest):

    Raises:
        errors.UnexpectedStatus: If the server returns an undocumented status code and Client.raise_on_unexpected_status is True.
        httpx.TimeoutException: If the request takes longer than Client.timeout.

    Returns:
        AnalyticsParameterError | Error | WidgetSpec
    """

    return (
        await asyncio_detailed(
            recipe_id=recipe_id,
            client=client,
            body=body,
            x_anseo_project=x_anseo_project,
        )
    ).parsed
