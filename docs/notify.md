# Tell a user: `notify`

The module `notify` reaches a user in the ways the user chose for a kind of
message: `site` (a row your website shows), `mail`, `webhook`, `sms` (Twilio) and
`push` (Firebase Cloud Messaging, HTTP v1).

State: `trial`.

## Set it up

```bash
vector2 install notify
vector2 install jobs        # needed for mail, SMS and push
vector2 secrets set notify.sms_token --flavor dev
vector2 secrets set notify.push_private_key --flavor dev
```

```toml
[modules]
use = ["db", "sqlite", "jobs", "notify"]

[notify]
ways = ["site"]                       # for a user who chose nothing
sms_account = "AC0123..."             # account SID
sms_sender = "+15005550000"           # a number of the account
push_project = "my-project"           # from the JSON key of the service account
push_client_email = "sender@my-project.iam.gserviceaccount.com"
per_hour = 30                         # for one user
sms_per_hour = 100                    # for one tenant
push_per_hour = 1000                  # for one tenant, one for each device
keep_days = 90
```

The token and the private key come only from the vault; in `vector.toml` they
are refused. `push_private_key` is the `private_key` of the JSON key, in PEM.
Run `vector2 migrate` for the tables.

## Send

```python
done = await self.notifier.send(
    user_id, "order.shipped", "On its way", text,
    address=email, phone="+15005550006", devices=tokens)
```

Pass what the ways of the user need. An `address` that is no plain address, and
an empty title, are refused by `send` itself. A title of several lines is one line
as the subject of a mail. `done.state` is `sent`, `again` (the same
`key=` was used) or `limited` (nothing was stored). An SMS has the text only, at
most 1600 characters. A push has title and text, at most 4000 bytes, to at most
10 devices.

## When it is sent

The call only stores. A job sends after the commit of the `@command`, after the
answer of the request; a command that rolls back sends nothing.

A text message or a push goes out **at most once**. It is tried again (8 times)
only when the provider surely did not take it. When the provider may have it
(no answer, a server error, a stopped process) it is not sent again.

A mail is the same, but for a stopped process: it is then sent again, with the same
Message-ID, so a user can get it twice.

## Dead numbers and tokens

```python
for one in await self.notifier.refused(user_id):
    remove(one.way, one.receiver)     # reason: bad_number, unsubscribed,
                                      # unregistered or bad_token
```

A number or token is listed only when the provider names it as the fault. A
wrong key or project is not listed. `refused` checks no permission: take the
user from the verified caller.

## Tests

In the flavor `dev` only, `sms_url`, `push_url` and `push_token_url` may name a
server on this computer. In every other flavor the addresses are fixed.

An address or receiver, title and text stay in the database until the message has
ended; then only a refused receiver stays. The job holds only the id of the message.
After an update, mails queued by the earlier release still go out, unless their
notice is gone. Update all processes together: an older one cannot read the new jobs. `userdata` exports and erases these rows, and the webhook event of a notice.
