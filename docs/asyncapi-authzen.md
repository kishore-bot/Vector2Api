# Events and access evaluation

With the OpenAPI module installed and in use, export the app's event descriptions.

~~~sh
vector2 api export --asyncapi events.json
~~~

The exporter uses [AsyncAPI 3.1.0](https://www.asyncapi.com/docs/reference/specification/v3.1.0). Each declared event gets a channel and a typed payload. Durable events describe the CloudEvents envelope used by broker relays. Send and receive operations reflect the declarations the app makes. Broker addresses depend on deployment and are left unset.

## AuthZEN Access Evaluation

Enable the endpoint in an app with stored roles by setting a resource identifier.

~~~toml
[roles]
authzen_resource = "orders"
~~~

Call POST /access/v1/evaluation with a bearer token for a named caller holding authzen:evaluate, Content-Type application/json and a body such as the following.

~~~json
{
  "subject": {"type": "user", "id": "user-42"},
  "resource": {"type": "application", "id": "orders"},
  "action": {"name": "orders:read"}
}
~~~

The endpoint needs `Access(stored=StoredRoles())`; without stored roles each call answers 503. No token answers 401, a token without `authzen:evaluate` answers 403. Subjects are of the type `user` and resources of the type `application`. The app cannot judge attributes, so a request with `properties`, or with a `context` key other than `tenant` (which must name the tenant of the asker), is answered with `false`. The resource must match the configured application. The tenant comes from the verified caller. The subject's stored roles determine the answer. An unknown subject or unsupported resource produces {"decision":false}. Responses do not cache. The endpoint implements the single evaluation operation of [AuthZEN Authorization API 1.0](https://openid.net/specs/authorization-api-1_0-final.html).
