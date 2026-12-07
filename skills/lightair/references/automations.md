# Lightair automations

An automation is a trigger, optional conditions and a list of steps. `set_automation` saves one
(replacing the automation with the same `id`; without an id, it adds a new one).

## Start here

1. `list_automations`: the existing automations, the ready-made **recipes**, the global
   variables, and the latest runs with what each step did.
2. If a recipe is close, `set_automation` with `{"recipe": "<key>"}`, then read it back and
   adjust it. Recipes: `shoutout`, `death-counter`, `timed-message`, `tts-donations`,
   `raid-welcome`, `first-chatter`, `points`, `giveaway`, `lurk`, `follow-scene`, `blank`.
3. Test it: `test_event` for event and chat triggers, `run_automation` (with `args` for a
   command's words) for the rest. Then read `list_automations` again: the latest run shows each
   step's result.

**Safety:** an automation's steps run as the person's own setup, so Lightair doesn't ask before
them the way it asks an agent. Never write or run an automation whose steps go live, end the
stream, start or stop a destination, stop a recording or switch scenes while live, unless the
person asked for exactly that automation. Never use one to get around a refusal.

## Shape

```json
{
  "name": "Shout-out",
  "enabled": true,
  "trigger": {"on": "command", "name": "!so", "who": "moderators"},
  "conditions": [{"left": "{{ target }}", "op": "is not", "right": ""}],
  "steps": [
    {"do": "chat", "text": "Go follow {{ target }}! twitch.tv/{{ target | lower }}"}
  ],
  "cooldown": 30
}
```

Fields: `name`, `enabled` (default true), `trigger`, `conditions?`, `steps`, `queue?` (runs
sharing a queue name wait their turn; empty runs at once), `cooldown?` (seconds before it runs
again for anyone), `user_cooldown?` (seconds before the same viewer can set it off again).

### Triggers

| `on` | Fields |
|---|---|
| `event` | `kinds?`: any of follow, sub, paid, cheer, raid (none: all); `platforms?`; `min_amount?`; `tests?` (default true: test events set it off too) |
| `command` | `name` (such as `!so`); `aliases?`; `who`: everyone (default), subscribers, vips, moderators, broadcaster |
| `chat` | `contains?` (empty: any message), `first_time?` (a viewer's first message ever) |
| `timer` | `minutes`; `min_messages?` (chat messages needed since the last run) |
| `output` | `what`: stream or record; `state`: start or stop |
| `start` | none: when Lightair starts |
| `hotkey` | `keys`, such as `cmd-alt-1` (works in any app) |
| `file` | `path`: runs when another app saves it; `{{ file.text }}` is its contents |
| `midi` | `message`: note or cc; `number` (-1 any); `channel` (1–16, 0 any) |
| `voice` | `phrase`: said into the microphone |
| `controller` | `button`: a game controller button (South, Start, DPadUp, …; empty any) |
| `manual` | none: run by `run_automation`, another automation, a Stream Deck key or a widget button |

### Conditions

`{"left", "op", "right"}`; all must hold. Both sides are templates. `op` is one of: `is`,
`is not`, `>`, `>=`, `<`, `<=`, `contains`, `starts with`, `chance` (left is a percentage,
right unused).

### Steps

| `do` | Fields |
|---|---|
| `chat` | `text`, `platform?` (default: where the trigger came from) |
| `call` | `method` (a Remote API method, such as `scene.switch`), `params` (templates allowed) |
| `speak` | `text`: said aloud on stream |
| `sound` | `file`, `volume?` (0–100, default 100) |
| `wait` | `seconds` |
| `var` | `name`, `op` (set, add, push, clear; default set), `value`, `user?` (this viewer's own) |
| `points` | `amount` (may be negative; a template) |
| `if` | `when` (conditions), `then` (steps), `else` (steps) |
| `random` | `choices`: a list of step lists; one runs |
| `run` | `automation`: another one by name or id, with this run's context |
| `http` | `url`, `method` (GET or POST), `body?`; the answer is `{{ http }}` afterwards |
| `script` | `code`: a JavaScript function body given `ctx`; what it returns is `{{ script.… }}`; `{stop: true}` ends the run; 10 seconds at most |
| `stop` | none: ends the run |

`call` takes Remote API method names, not MCP tool names: `scene.switch` `{scene}`,
`object.update` `{object, scene?, visible, …}`, `source.update` `{source, settings}`, `audio.set`
`{track, volume_db?, muted?}`, `record.marker`, `clip.save`, `soundboard.play` `{pad}`,
`media.action` `{source, action}`, `vars.set` `{name, value}`.

## Templates

Text is filled in from the run's context:

| Variable | Is |
|---|---|
| `{{ name }}` | Who set it off (display name); `{{ user.login }}`, `{{ user.roles }}` too |
| `{{ message }}` | Their chat message |
| `{{ platform }}` | twitch, youtube, kick, … |
| `{{ kind }}` | follow, sub, paid, cheer, raid or message |
| `{{ amount }}` | An event's amount as shown (bits, "$5.00", months) |
| `{{ value }}` | The same amount as a number, for comparisons |
| `{{ viewers }}` | A raid's size (0 for anything else) |
| `{{ reward }}` | A channel-points reward's name |
| `{{ args.0 }}`, `{{ arg }}` | A command's first word; all its words |
| `{{ target }}` | A command's first word without a leading @ |
| `{{ vars.x }}` | A global variable (also set with `widgets` set_var) |
| `{{ user_vars.x }}`, `{{ viewer.points }}` | This viewer's variable; their points |
| `{{ random 1 6 }}` | A random whole number in the range |

Filters: `| upper`, `| lower`, `| trim`, `| strip_at`, `| default: x` (when empty).

## Examples

**Thank followers**

```json
{"name": "Thanks for the follow", "trigger": {"on": "event", "kinds": ["follow"]},
 "steps": [{"do": "chat", "text": "Welcome aboard, {{ name }}!"}], "queue": "alerts"}
```

**A !lurk command**

```json
{"name": "Lurk", "trigger": {"on": "command", "name": "!lurk"},
 "steps": [{"do": "chat", "text": "{{ name }} is lurking. Enjoy!"}], "user_cooldown": 300}
```

**Welcome raids that are worth it**

```json
{"name": "Big raid", "trigger": {"on": "event", "kinds": ["raid"]},
 "conditions": [{"left": "{{ viewers }}", "op": ">=", "right": "10"}],
 "steps": [{"do": "chat", "text": "{{ viewers }} raiders from {{ name }}! Welcome!"},
           {"do": "speak", "text": "Thank you {{ name }} for the raid!"}],
 "queue": "alerts"}
```

**A death counter**

```json
{"name": "Death", "trigger": {"on": "command", "name": "!death", "who": "moderators"},
 "steps": [{"do": "var", "name": "deaths", "op": "add", "value": "1"},
           {"do": "chat", "text": "Deaths: {{ vars.deaths }}"}]}
```

The `death-counter` recipe is a fuller version of this one. For sound files, use a path the
person gave you; don't invent one.
