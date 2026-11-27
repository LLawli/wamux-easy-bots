# The bot contract

A bot is one [KDL v2](https://kdl.dev) file. This document is the reference
for what that file may contain and what each part means. The examples in
`examples/` are the contract's acceptance tests: every change here keeps them
loading.

```kdl
bot "cadastro-rpg" {
    account "principal"
    listen { group "120363000000000001@g.us" trigger=mention-or-reply }
    commands prefix="!" {
        command "ping" { reply "pong" }
    }
}
```

KDL notes that matter here:

- Booleans are `#true` and `#false`.
- A node takes one `{ }` block. That is why `else-if` and `else` start on a
  line of their own after the `}` of the `if`, and why `if all` carries its
  body in a `then { }` child.
- `;` separates nodes on one line: `{ reply "x"; stop }`.
- `/-` comments out the next node, with everything inside it.

## `bot`

`bot "<name>" { ... }`, one per file. The name is lowercase letters, digits and
`-`, and is unique among the bots the process runs.

| Child | Required | Meaning |
|---|---|---|
| `account "<ref>"` | yes | The wamux account the bot speaks through: its name or uuid, as `wamux-easy-bots accounts` lists them. |
| `listen { }` | yes | Which conversations reach the bot, and when. |
| `memory <mode> { }` | no | Who owns a position in the flow. Default `per-user`. |
| `store "<name>" { }` | no, repeatable | Data the bot keeps and searches. |
| `presence { }` | no | Contacts whose online status the bot follows. |
| `commands { }`, `flow { }` or `forward { }` | at most one | What the bot does with an accepted message. |
| `events "<event>" ...` | no | With `forward` only: the events handed to the script. |
| `on "<event>" { }` | no, repeatable | What the bot does with other events. |

A bot handles something: it has one of `commands`, `flow` or `forward`, or at
least one `on`.

Several bots may share one account. Each message is offered to every bot on
that account; `listen` decides which of them take it.

## `listen`

```kdl
listen {
    group "120363000000000001@g.us" trigger=mention-or-reply
    groups trigger=mention            // every group
    contact "5561999990000"           // this person, in private
    dm                                // every private conversation
    answers trigger
}
```

`group`, `groups`, `contact` and `dm` each accept a `trigger`:

| `trigger` | The message is accepted when |
|---|---|
| `all` | always |
| `mention` | it mentions the bot's account |
| `reply` | it quotes a message this bot sent |
| `mention-or-reply` | either of the above |

The default is `all` for `contact` and `dm`, `mention-or-reply` for `group`
and `groups`. A conversation matched by more than one line uses the most
specific one: `contact` over `dm`, `group` over `groups`.

`answers` sets how an `ask` or `poll` waiting on a person is answered, for the
whole bot (an `ask` may override it with `answer=`):

| `answers` | The person's next message answers it when |
|---|---|
| `trigger` (default) | it would be accepted by the trigger above |
| `reply` | it quotes the question |
| `any` | always: any message from that person in that conversation |

`any` makes group conversations natural (nobody has to mention the bot to
answer) at the cost of taking a side remark as the answer. That trade-off is
the bot author's.

A command always starts over: a person waiting on a question who sends a
command runs that command, and the question is dropped.

Nothing the bot's own account sends reaches a bot: not the bots' messages,
not another program's on the same wamux, not what someone types on that
WhatsApp. Without that, two bots, or a bot and another automation, could
answer each other forever.

The trigger applies to messages. Reactions, receipts and calls only need their
conversation to be listed. Presence updates go to the bots that follow that
contact in `presence`, whatever `listen` says. An edit or a deletion is not a
new message and reaches no bot.

A `contact` is written as a phone number (any spacing, `+` and `-` are
ignored), a phone jid, or a `@lid`.

## `memory`

```kdl
memory per-user {
    expire-after "15m" reply="Cadastro cancelado por falta de resposta."
}
```

| Mode | One position in the flow for |
|---|---|
| `per-user` | each person in each conversation |
| `per-chat` | each conversation |
| `shared` | the whole bot |

Events that share a position are handled one at a time, in arrival order.
Events with different positions run in parallel, so two people registering in
the same group never see each other's flow.

`expire-after` drops a position that has waited longer than the duration
(`30s`, `15m`, `2h`, `1d`), sending `reply` when given. An `ask` with its own
`timeout` expires the same way after that time instead. A position is saved
on disk while it waits, so it survives a restart of the bots.

## `store`

```kdl
store "personagens" {
    index "nome"
}
```

A named collection of records. A record is a set of fields under a key.
`index` makes a field fast to search; searching a field without an index works
and reads the whole store. Stores live in the process's SQLite database and
belong to the bot: another bot cannot read them.

The key is how a record is found again. One record per person:
`key="{{sender.lid}}"`. Many records, each its own: `key="{{message.id}}"`
(unique; it is the id of the message being handled, so after an `ask` it is
the answer's, which is just as unique). A record found by
`search` carries its key as `{{r.key}}`, which is how a flow changes or
deletes the record it found:

```kdl
search "tarefas" texto="{{texto}}" into="achadas"
for each="t" in="achadas" {
    update "tarefas" key="{{t.key}}" { field "feito" "sim" }
}
```

Beyond equality, `where` lines compare a field (or `key`) with any
[condition operator](#conditions):

```kdl
search "tarefas" feito="nao" into="achadas" {
    where "texto" contains="{{command.args}}" ignore-case=#true
    where "prioridade" gte=2
}
```

Equalities written as settings use the store's indexes; `where` lines are
checked on what they leave, so a store searched by `where` alone is read
whole.

`key` is therefore not a field name. Every value in a store is text: a
quantity saved as `"5"` is read back as `5` by a number comparison or by
`add`, which is how a stored count changes:

```kdl
search "estoque" key="{{command.word.1}}" into="item"
for each="i" in="item" {
    set "qtd" "{{i.qtd}}"
    add "qtd" "{{command.word.2}}"
    update "estoque" key="{{i.key}}" { field "qtd" "{{qtd}}" }
}
if "{{item.count}}" equals=0 { reply "Não tenho {{command.word.1}}." }
``` A `save` or `delete` whose key comes out
empty fails the run (it would save a record nothing can find); `stored=` with
an empty key is false.

## `presence`

```kdl
presence {
    contact "5561999990000"
}
on "presence" {
    if "{{presence.online}}" equals="true" { send "Bom dia!" to="{{presence.jid}}" }
}
```

The process keeps one subscription per contact across all bots, subscribing
when the first bot needs a contact and unsubscribing when the last one stops
needing it.

## What the bot does with a message

### `commands`

```kdl
commands prefix="!" {
    unknown reply="Não conheço esse comando."   // or: unknown ignore
    command "cadastro" alias="registrar" { ... }
}
```

The first word after the prefix picks the command, ignoring case (phone
keyboards capitalize the first letter, so `!Cadastro` is `!cadastro`).
Inside a command, `{{command.args}}` is the rest of the message, and
`{{command.name}}` the command as written: `!anota comprar pão` gives
`anota` and `comprar pão`. `{{command.word.N}}` is the Nth word of the
arguments and `{{command.after.N}}` the text after it, so `!add 2 comprar
leite` gives `word.1` = `2` and `after.1` = `comprar leite`; a word that is not
there is empty. All of them keep their value for the whole run, after an
`ask` too. `{{message.text}}` is the whole message, prefix and command
included. `unknown` decides what an
unrecognized command gets; a message without the prefix is ignored, unless it
answers a waiting `ask` or `poll`. The default for `unknown` is `ignore`.

### `flow`

```kdl
flow {
    run "python3" "llm.py" "{{message.text}}"
}
```

For bots that are not command-driven: every accepted message runs the flow,
unless it answers a waiting `ask` or `poll`, in which case the flow resumes
there. While a question waits, a message that does not answer it (per
`answers`) is ignored: the flow keeps waiting until it is answered or the
position expires. With `commands`, a command starts over instead.

### `forward`

```kdl
events "message" "reaction"
forward {
    run "python3" "cadastro.py" "{{sender.lid}}" "{{message.text}}"
    timeout "10s"
    output "json"
    on-error reply="Algo deu errado."
}
```

Every accepted event listed in `events` (default: `"message"`) runs the script.
The script keeps its own state; the bot only filters and delivers. There is
no filter by text: a script that answers only some messages (a prefix, a
keyword) checks for it and prints nothing for the rest. For commands with a
script behind each, `commands` with `run` is the simpler shape. `on-error` is
`ignore` (the default) or `reply="<text>"`, a fixed text: to tell the person
why something failed, print the explanation and exit 0. See
[Scripts](#scripts).

## `on`

```kdl
on "reaction" { if "{{reaction.emoji}}" equals="❤️" { react "🙏" } }
on "call" { send "Não atendo ligações." }
```

Events: `message`, `receipt`, `presence`, `reaction`, `poll-vote`, `call`.

### Reactions

A reaction reaches `on "reaction"` only when it is to a message this bot sent.
A message sent with `name="<name>"` can have a handler of its own, which is how
a bot offers several dialog trees, one per message:

```kdl
command "menu" {
    reply "Reaja: 👍 para entrar, 👎 para sair" name="entrada"
    reply "Reaja com a classe: 🗡️ 🔮 🏹" name="classe"
}
on "reaction" message="entrada" { if "{{reaction.emoji}}" equals="👍" { reply "Bem-vindo!" } }
on "reaction" message="classe" { reply "Classe escolhida: {{reaction.emoji}}" }
on "reaction" { reply "Reagiu a outra mensagem minha." }
on "reaction" scope="all" { reply "Reagiu a qualquer mensagem." }
```

The most specific handler takes a reaction: the one naming the message, then
the one for the bot's own messages, then `scope="all"` (any message in a
listed conversation, the bot's or anyone's). `{{reaction.message}}` is the
name of the reacted message, empty when it has none. `{{reaction.target-id}}`
is the reacted message's full id. Changing a reaction is a new reaction;
taking one back reaches no bot. The bot remembers who
sent what for 30 days; a reaction to an older message reaches only
`scope="all"`. A `forward` script gets reactions to the bot's own messages.
Mentions and replies are not separate events: they are properties of a
`message` (`message.mentions`, `message.quoted.id`). A new event kind is one
entry in the event table of the code, its template variables, and a line here.

## Actions

| Action | Effect |
|---|---|
| `reply "<text>" [name="<name>"]` | Sends to the conversation, quoting the message that started the run. `name` is for [reactions](#reactions). |
| `send "<text>" [to="<jid>"] [name="<name>"]` | Sends without quoting, to the conversation or to `to`. |
| `react "<emoji>"` | Reacts to the message that started the run. |
| `sticker` | Sends a sticker made of the message's image or video, or of the one it replies to. See [Stickers](#stickers). |
| `delete-message` | Deletes the message replied to for everyone (`target="message"`: the command itself). See [Moderating a group](#moderating-a-group). |
| `remove-member ["<who>"]` | Removes someone from the group: the one named, else the first one mentioned, else the author of the message replied to. |
| `ask "<text>" into="<var>" [answer=...] [timeout="<dur>"]` | Sends the question and waits for the person's answer, the whole text of their message. |
| `poll "<question>" into="<var>" [multiple=#true] { option "<text>" ... }` | Sends a poll and waits for this person's vote: the option chosen, or the list of them with `multiple`. Taking a vote back keeps it waiting. |
| `set "<var>" "<value>"` | Sets a flow variable. `set "x" ""` empties it. |
| `add "<var>" <number>` | Adds a number to a variable, which counts as 0 when unset: `add "pontos" 1`, `add "total" "{{valor}}"`, `add "vidas" -1`. A value that is not a number fails the run. |
| `map "<var>" "<value>" [ignore-case=#true] { "<case>" "<result>" ... else "<result>" }` | Sets the variable to the result of the case the value matches (spaces at either end ignored), or to `else`'s. No match and no `else` fails the run. See below. |
| `save "<store>" key="<key>" { field "<name>" "<value>" ... }` | Writes a record, replacing the one under that key. |
| `update "<store>" key="<key>" { field "<name>" "<value>" ... }` | Changes the fields named and keeps the others. No record under that key fails the run: `update` never creates one. |
| `search "<store>" [<field>="<value>" ...] into="<var>" [{ where ... }]` | Finds records whose fields equal the values (`key=` matches the key), in the order they were first saved, and that pass every `where` line. Each record has its fields and `key`. |
| `delete "<store>" key="<key>"` | Removes a record. |
| `run "<program>" "<arg>" ... [into="<var>"] [output="text"] [timeout="<dur>"]` | Runs a script. With `into`, its stdout (spaces and newlines at either end removed) goes to a variable; without it, its output is sent. |
| `stop` | Ends the run and releases the position in the flow. |
| `try { ... }` `catch { ... }` | Runs `catch` when an action inside `try` fails. See [Errors](#errors-try-and-catch). |
| `if`, `else-if`, `else`, `while`, `for` | See [Control flow](#control-flow). |

Messages a run sends are delivered in order: each one is sent only after the
WhatsApp server acknowledged the previous one.

A `map` turns one value into another without a script, such as a grade
written out into a number:

```kdl
ask "Que nota você dá, de zero a dez?" into="resposta"
map "nota" "{{resposta}}" ignore-case=#true {
    "zero" "0"
    "cinco" "5"
    "oito" "8"
    "três" "3"
    "tres" "3"
    else "?"
}
if "{{nota}}" equals="?" { reply "Não entendi a nota."; stop }
```

A `when` line matches with any [condition operator](#conditions) instead of
an exact text, so a table stays short: `when matches=#"^(3|tr[eê]s)$"# "3"`
covers "3", "três" and "tres". Lines are tried in file order and the first
that matches wins; `ignore-case` applies to every line, patterns included.
`when` and `else` are therefore not cases.

## Control flow

```kdl
if "{{idade}}" gte=18 {
    reply "Pode entrar."
}
else-if "{{idade}}" gte=16 {
    reply "Só com responsável."
}
else {
    reply "Não pode."
}

while "{{nome}}" not-matches="^[A-Za-z ]{3,30}$" limit=5 {
    ask "Nome inválido. Qual o nome?" into="nome"
}

for each="p" in="todos" { ... }                  // a list variable
for each="classe" "Guerreiro" "Mago" { ... }     // a literal list
```

`index="<var>"` numbers the items from 1, so a person can answer "the 2nd":

```kdl
search "tarefas" into="todas"
set "lista" ""
for each="t" in="todas" index="n" {
    set "lista" "{{lista}}\n{{n}}. {{t.texto}}"
}
reply "{{lista}}"
```

and the same loop finds the one they named, after checking that number
exists (a `for` that finds nothing does nothing, and says nothing):

```kdl
if "{{command.args}}" gt="{{todas.count}}" { reply "Não há a tarefa {{command.args}}."; stop }
for each="t" in="todas" index="n" {
    if "{{n}}" equals="{{command.args}}" { delete "tarefas" key="{{t.key}}" }
}
```

`else-if` and `else` must follow an `if` or `else-if` directly. `while` stops
after `limit` turns (default 100) and fails the run instead of looping
forever: the person gets no message, the bot's log says why, and the
position is dropped. To answer them, keep the count yourself and stop first:

```kdl
ask "Qual o nome?" into="nome"
while "{{nome}}" not-matches=#"^[A-Za-zÀ-ÿ ]{3,30}$"# limit=4 {
    add "tentativas" 1
    if "{{tentativas}}" gte=3 { reply "Vamos parar por aqui. Mande !cadastro de novo."; stop }
    ask "O nome precisa ter de 3 a 30 letras. Qual o nome?" into="nome"
}
```

### Conditions

| Form | True when |
|---|---|
| `"<value>" <op>="<operand>" [ignore-case=#true]` | the comparison holds |
| `stored="<store>" key="<key>"` | the store has a record under that key |
| `admin="<who>"`, `not-admin="<who>"` | the person (a jid or a phone number) is, or is not, an admin of the group the run is in; outside a group it fails the run |
| `run "<program>" "<arg>" ...` | the script exits 0 (1 is false, anything else fails the run) |

Operators: `equals`, `not-equals`, `contains`, `not-contains`, `starts-with`,
`ends-with`, `matches`, `not-matches` (regular expressions), and `gt`, `gte`,
`lt`, `lte` (numbers; a value that is not a number fails the run).
`ignore-case=#true` works with every text operator, `matches` included.

Regular expressions use [Rust's syntax](https://docs.rs/regex/latest/regex/#syntax)
(close to Perl's, without look-around) and match anywhere in the text unless
anchored with `^` and `$`. Write them as KDL raw strings, `#"..."#`, so a
backslash is a backslash: `matches=#"^\d+$"#`. In a normal string it has to
be doubled: `matches="^\\d+$"`.

The operand is a template like the value, so two fields compare directly:
`if "{{i.qtd}}" lt="{{i.min}}"`.

`equals` and `not-equals` ignore spaces at either end, which phones often add.
Numbers are read as people type them: `10`, `2.5` or `2,5`.

Combining conditions:

```kdl
if all {
    check "{{idade}}" gte=18
    any {
        check "{{classe}}" equals="Mago"
        check stored="vips" key="{{sender.lid}}"
    }
    then {
        reply "Bem-vindo."
    }
}
```

`all`, `any` and `none` take `check` lines (the forms above) and nest. The
same blocks work after `else-if` and `while`. `none` is how a script's "yes"
becomes a "no": repeating a question while a validating script says the
answer is not valid reads

```kdl
while none {
    check run "./valido.sh" "{{valor}}"
    then { ask "Valor inválido. Quanto?" into="valor" }
}
```

### Stickers

`sticker` turns the image or video sent with the command, or the one the
command replies to, into a sticker and sends it as an answer:

```kdl
command "figurinha" {
    try { sticker }
    catch { reply "Mande ou responda uma imagem ou vídeo: {{error.message}}" }
}
```

A reply that quotes a photo without carrying a copy of it (some clients send
only the quoted message's id) still works when the bot saw that photo arrive:
it remembers the media of the last 2,000 messages.

A photo becomes a still sticker; a video or GIF becomes an animated one from
its first 6 seconds; a sticker is sent again as it is. The picture is fitted
in 512×512 with a transparent border, and the quality is lowered until the
file fits WhatsApp's limits (100 KB still, 500 KB animated). `from="message"`
or `from="quoted"` takes only one of the two. Audio and documents that are not
images or videos fail, and so does a message with no media: wrap it in `try`
to answer the person. `name=` names the sent sticker, like `reply`.

It needs [ffmpeg](https://ffmpeg.org) with WebP support on the machine;
`check` warns when a bot makes stickers and ffmpeg is missing.

### Moderating a group

`remove-member` and `delete-message` act on the group the command was sent in,
and need the bot's account to be an admin there. `if admin="<who>"` and
`not-admin=` ask WhatsApp who the admins are (read again at most every 30
seconds), so a command can be kept to admins:

```kdl
command "remover" {
    if not-admin="{{sender.lid}}" { reply "Só admins removem."; stop }
    try {
        remove-member
        reply "Removido."
    }
    catch { reply "Não consegui: {{error.message}}" }
}
command "apagar" {
    if not-admin="{{sender.lid}}" { stop }
    try { delete-message }
    catch { reply "Não consegui apagar: {{error.message}}" }
}
```

`/remover @fulano` removes the person mentioned; `/remover` replying to a
message removes who wrote it. The bot's own mention (how it was called) is
never the target, and neither is its own message. A failure (the bot is not
an admin, the person already left, nobody was named) runs `catch`.

`delete-message` deletes the bot's own messages today. Deleting someone
else's message needs wamux to delete as a group admin
([LLawli/wamux#276](https://github.com/LLawli/wamux/issues/276)); until that
ships it fails with that reason instead of pretending to work.

### Errors: `try` and `catch`

An action that fails (a script that exits non-zero, an `update` of a key
with no record, a send WhatsApp refuses, a `while` past its limit, a `map`
with no match) ends the run. Inside `try`, it runs the `catch` that follows
instead, with the reason in `{{error.message}}`, and the flow goes on after
it:

```kdl
try {
    run "./cobrar.sh" "{{sender.lid}}"
    reply "Pago."
}
catch {
    reply "Não consegui cobrar: {{error.message}}"
}
reply "Obrigado!"
```

`catch` must follow its `try` directly. A `try` without `catch` ignores the
failure and goes on. Tries nest: the innermost one around the failure
catches it. A `try` holds across an `ask`, like a loop. `{{error.message}}`
exists only after a `catch` begins.

## Templates

Any string may contain `{{path}}`, replaced when the action runs. To write
`{{` literally, write `{{"{{"}}`.

| Path | Value |
|---|---|
| `sender.lid`, `sender.phone`, `sender.name` | Who sent the event (`phone` is empty when WhatsApp did not tell) |
| `chat.jid`, `chat.kind` | The conversation; `kind` is `group` or `dm` |
| `message.id`, `message.text` | The message being handled (after an `ask`, the answer); `text` has the leading mention of the bot removed |
| `message.full-text` | The text exactly as sent |
| `message.mentions`, `message.quoted.id` | Who it mentions; what it quotes |
| `message.quoted.sender` | Who wrote the quoted message (empty when it quotes nothing) |
| `message.media.kind`, `.mime`, `.seconds` | The message's own media: `image`, `video`, `audio`, `document`, `sticker`, or empty; its type; its length for audio and video |
| `message.quoted.media.kind`, `.mime`, `.seconds` | The same for the quoted message's media |
| `reaction.emoji`, `reaction.target-id`, `reaction.message` | On `reaction`; `message` is the reacted message's `name` |
| `vote.options` | On `poll-vote`: the chosen options |
| `presence.jid`, `presence.online`, `presence.state` | On `presence` |
| `receipt.type`, `receipt.message-ids` | On `receipt` |
| `call.from`, `call.action` | On `call` |
| `command.name`, `command.args`, `command.word.N`, `command.after.N` | Inside a `command`: the command as written, the text after it, its Nth word, and the text after that word |
| `bot.name`, `bot.account` | The bot itself |
| `<var>`, `<var>.<field>`, `<var>.count` | Flow variables, records and lists |

A path that is neither a known variable nor assigned earlier in the flow is a
load error, not an empty string at run time.

## Scripts

A script is a program in any language, started without a shell: each item
after `run` is exactly one argument, so a message can never become a command.
It receives:

- the arguments, with templates filled in;
- the whole event as one JSON object on stdin (below);
- the common fields in the environment: `WAMUX_BOT`, `WAMUX_EVENT`,
  `WAMUX_CHAT`, `WAMUX_SENDER_LID`, `WAMUX_SENDER_PHONE`, `WAMUX_SENDER_NAME`,
  `WAMUX_MESSAGE_ID`, `WAMUX_TEXT`.

A run that exceeds `timeout` (default `30s`) is killed and counts as failed.
It runs in the directory of the bot file, where a relative program
(`./pode-sair.sh`) is looked for. `wamux-easy-bots check` makes sure such a
program is there and executable, and warns when a bare one (`python3`) is not
in `PATH`.

A script reads a store through the flow: `search` into a variable before the
`run`, and the records arrive in `vars`, each with its `key`. It never opens
the bots' database itself.

### stdin

The event as one object: `event` (its kind, as `on` writes it), the
[template variables](#templates) of that event nested by their dots, and
`vars`, the flow's variables at that point (empty for `forward`, which has
no flow). A message:

```json
{
  "event": "message",
  "bot": { "name": "cadastro-rpg", "account": "acc-uuid" },
  "chat": { "jid": "40704260722712@lid", "kind": "dm" },
  "sender": { "lid": "40704260722712@lid", "phone": "556195950494", "name": "Luka" },
  "message": {
    "id": "3EB0A36B...", "text": "!lista", "full-text": "!lista",
    "mentions": [], "quoted": { "id": "3EB0..." }
  },
  "vars": {
    "nome": "Aragorn",
    "todos": [ { "key": "40704260722712@lid", "nome": "Aragorn", "classe": "Mago" } ]
  }
}
```

Other events carry `reaction` (`emoji`, `target-id`, `message`), `vote`
(`options`), `presence` (`jid`, `online`, `state`), `receipt` (`type`,
`message-ids`) or `call` (`from`, `action`) in place of `message`. A field
WhatsApp did not send is absent or empty. Inside a command, `vars.command`
holds `name` and `args`.

### Exit status

| Status | As an action | As a condition |
|---|---|---|
| 0 | output is used | true |
| 1 | failed | false |
| other | failed | failed |

### Output

With `output "text"` (the default), stdout with surrounding whitespace removed
is sent as one `reply`; empty stdout sends nothing.

With `output "json"`, stdout is one JSON object:

```json
{
  "ordered": true,
  "actions": [
    { "text": "Personagem salvo.", "reply": true },
    { "text": "Agora escolha a classe:" },
    { "poll": { "question": "Classe?", "options": ["Guerreiro", "Mago"] } },
    { "react": "👍" }
  ]
}
```

Each action has exactly one of `text`, `poll` or `react`, and optionally
`reply` (quote the message that started the run; default `false`), `to`
(another conversation's jid) and `name` (for [reactions](#reactions)). A
`react` goes on the message that started the run.

`ordered` (default `true`) sends each action only after the WhatsApp server
acknowledged the previous one, so they arrive in the order written. If one
fails or is not acknowledged within 15 seconds, the rest are not sent and the
run counts as failed. `"ordered": false` sends them all at once, in no
guaranteed order.

stdout that is not a valid object of this shape fails the run; the bot never
guesses whether text was meant as JSON.
