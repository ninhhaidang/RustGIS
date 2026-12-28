# AI Assistant

<figure markdown="span">
  ![The AI Assistant pane: asked for the five most populous African countries, it read the Countries table, selected them and zoomed to them](https://assets.rustgis.app/images/assistant.webp)
  <figcaption>The AI Assistant selects the five most populous African countries and zooms to them.</figcaption>
</figure>

**Analyze › AI Assistant** (also View › Windows, or Command Search) opens a chat pane. Ask a
question about your data or say what to do with the map, and the assistant answers by running
RustGIS commands and geoprocessing tools for you:

- "Which 5 countries have the largest GDP?" reads the Countries table and answers.
- "Label the cities with their names, and zoom to Tokyo."
- "Buffer the cities by 200 km and colour the result by population."
- "Switch to a dark basemap and hide the rivers."

Each step it takes shows in the conversation (click one to see its parameters and result).
It can run several commands in one step, which one Ctrl+Z takes back together. Project edits use
the usual undo history, so Ctrl+Z takes them back; undo does not remove exported files or reverse
actions outside the project. Check the tool results and map rather than relying only on the
model's reply. The Undo arrow below a reply takes back its project edits together. Hover over it
to see what changed, or tap the arrow on a phone to open the details and confirm. Undo any later
changes first. If Undo History no longer reaches the whole reply, the details explain why the
action is unavailable. Once the whole reply is undone, the Redo arrow restores its edits.
The details for a reply that uses files say “Any files this reply touched stay where they are.”
A step that gives a command or tool a parameter it doesn't take is refused and changes nothing,
so a misspelt key never leaves part of a change to undo; the assistant sees the parameters it
takes and tries again.

At the [**Ask** access level](#access), choose **Allow** or **Decline**
when a command would read or write files, connect to an address on the internet, run a plugin,
script, task or model, or replace the project. SQL queries also ask because SQL can access files
and the network. **Don't ask again for exactly this action** remembers the exact command and all
its parameters, not general access to a file or server. Plugin commands and tools, user automation and
project replacement ask every time.

The approval freezes the ordered operations shown, including tool defaults, target layers,
selected layers used implicitly, and the current source and account choices. Changing those,
editing a task or notebook, reloading a plugin, or replacing the project requires a new review.
A remembered operation must match the same contents and targets; at most 64 are retained for
the conversation. Large or unresolved requests refuse before running: split them into smaller
steps or run them yourself. Reviews are bounded to 1,000 operations, four nested items, 64 KiB
of frozen parameters and bindings, and 4 KiB of displayed text.

Queued tools and downloads keep the initiating caller's authority. Stop, a revoked agent grant,
a disabled plugin or project replacement prevents a new stage or result from being applied.
A network request already sent may still finish; its revoked result is discarded. Tasks,
notebooks and models opened from files, or made or changed by an assistant, agent or plugin,
remain restricted to project edits. Undo restores the provenance of the exact content it restores.

Enter sends, Shift+Enter starts a new line, and Up and Down recall earlier messages when the
message box is empty or showing a recalled message. Drag the grip above it to resize it.
**Stop** ends the current assistant run; background local-agent threads have their own Stop
controls.

Type `@` in the message box and pick a layer by name. For example, `@Countries` refers to
Countries and `@"Major Roads"` refers to Major Roads. The mention stays in your message as text.
When you send it, the Assistant gives the provider the named layer's type, feature count, fields
and extent where available. You can type the same syntax with `rustgis-cli ask`. An unknown layer
name stays in the message as typed.

From the command line, `rustgis-cli ask` sends one request (see
[Command Line](../cli.md#asking-the-ai-assistant)).

## Access

**Access**, above the message box, says what the assistant runs without asking.

| Level | Runs without asking | Still asks |
| --- | --- | --- |
| **Ask** | Project edits | Files, the internet, SQL, scripts, tasks, notebooks, models, plugins, app settings and replacing the project |
| **Project folder** | Also Add Data (and listing a file's layers or columns) for files in the saved project's folder, and Export Map, Export Features, Export Table and the geoprocessing history's code (`gp.historyScript`, `gp.historyCode` with a `.py`, `.sh` or `.txt` `path`) to new files there | Everything else Ask asks about: overwriting a file, files elsewhere, hidden or linked ones, every other file command, the internet, SQL, scripts and plugins |
| **Full access, for this session** | Also file operations with known, ordinary inputs and destinations, the internet, scripts, tasks, notebooks, models and installed plugins | Protected file paths, operations whose file inputs or destinations RustGIS cannot fully identify in advance, SQL queries, and changes to plugins, the GeoLibre tools, connections, sign-ins, saved credentials or app settings. The session log and the session script, S3 bucket listings that use a connection, and replacing the project also require approval. |

**Project folder** needs a saved project: it works in the folder holding the `.rgis` file, and the
assistant is told that folder's path. An unsaved project (or one opened from a package) has no
folder, and one saved in your home folder or above it is too broad: the level then asks as **Ask**
does, and says so under the choice. Use paths inside that folder tree, without hidden names or
links: a full path without parent traversals, or one relative to the folder, which is read from it. An export needs an unused basename. Every file the operation
might open, including a linked layer's source that an export reopens, must be identified and
inside the tree. Protected app files and paths that cannot be identified need fresh approval.

Add Data runs without approval for CSV, TSV, TXT, DAT, XLSX, GeoJSON, JSON, GPX, GeoPackage,
FlatGeobuf, Parquet, Shapefile and GeoTIFF files within the folder. Every file of the same name
beside it (a Shapefile's `.shx`, `.dbf`, `.prj` and `.cpg`, a GeoTIFF's world file, `.aux.xml`,
`.ovr` and `.prj`, the QGIS style) must be a plain file there too, not a link, and each is
checked again as it is opened, also when a linked layer reads it later. The Assistant's add reads
only the pictures embedded in that style, never one it names by file. Formats with unresolved
companion files or external references, such as VRT and KML, still ask. Saving a project directly in
Documents makes the whole Documents tree available for these operations. Checks are made just
before the command runs. They exclude hard-linked files, and cannot prevent concurrent
changes to files or links after the check. The desktop default changed from **Ask** to
**Project folder** for profiles without a saved choice, including profiles from older versions.
To go back to **Ask**, choose it in **Access** above the message box. RustGIS remembers an
explicit **Ask** or **Project folder** choice. The phone starts at **Ask**, and the browser
starts at **Ask** because it has no project folder to offer.

Full access is never saved: a launch returns to the remembered level, and turning the assistant off ends it. While it is on, a warning above the message box and **Assistant: full access** in
the status bar say so; **Back to Ask**, or a click on the status bar, ends it, from the
assistant's next action on. On a phone, a warning and **Back to Ask** also appear above the bar
when the assistant is idle and its sheet is closed. Subagents work at the same level.

All levels ask before changing the default raster style (`raster.setDefaultStyle`), which is an
app setting, and before excluding features from Needs attention (`attention.exclude`), as the reason
is saved with the project as yours: the card shows it with the layer and how many shapes. When an
operation still asks at Full access, it needs fresh approval even if you previously approved it in
Ask. Import QGIS and GeoLibre projects yourself because the files and
web addresses they name cannot be reviewed before opening them. If you approve an Assistant's
QGIS style import, only the marker pictures embedded in the style are read, not those it names by
file; a marker this leaves without its picture is reported as `dropped.style-picture`. A connected
agent's QGIS project import can run under its explicit full grant and follows the same picture rule.
A style passed with `layer.addDataText` or `layer.addDataBytes` as `qgisStyleText` has no folder,
so a picture it names by file cannot be read for any caller and is reported as
`dropped.marker-picture`; embed that picture instead.

With full access, a layer or web page written to mislead the model can have it overwrite data
files or send data out without asking. Use it with data and models you trust, and check what the
conversation says it ran. RustGIS refuses external runners it hasn't reviewed. A task, notebook
or model that came from a file or was made by an assistant, agent or plugin can only edit the
project.

In the browser there are no files on disk to read or write: exports download, and full access
lasts until you close or reload the page.

The choice covers only the assistant built into RustGIS. [Connected agents](#connect-my-agent)
keep their own settings, as do the [agents on this computer](#agents-on-this-computer) that the
assistant hands tasks to. Handing one a task still asks unless you turned that off for them.

## Choose who answers

In the desktop app, until you choose an AI, the pane shows the ways to use one.

On a computer, the top of the chat pane says who answers. **AI** names it, such as **ChatGPT**,
**Gemini** or **Ollama**: a service that carries many makers' models, such as OpenRouter or
Opper, goes by its own name. **Another AI…** shows the choices to set up a different one.
**Using** says how it is reached and with which model, such as **Your API key** or **Your
ChatGPT account**. When there is more than one way, it is a menu: choosing one that isn't set up
yet opens the settings for its key or sign-in. The browser and phone choose in the settings.

Some accounts only work in their own agent, such as a Google account in Google Antigravity CLI,
a GitHub Copilot plan in GitHub Copilot CLI and a Cursor plan in Cursor. When RustGIS finds that
agent on this computer, it is offered here: **Gemini** with **Your Google account**, **GitHub
Copilot** and **Cursor**. goose and OpenCode, which run the AI you set up in them, appear under
their own names. Codex, Gemini CLI and Claude Code are not offered here: RustGIS reaches the same
ChatGPT account and Gemini key itself, and Anthropic's terms don't cover a Claude plan used this
way. You can still [connect them](#connect-my-agent) or have the assistant
[hand them tasks](#agents-on-this-computer).

If you install an agent while RustGIS is open, open Assistant settings to refresh the list.
Install `rustgis-cli` beside the desktop app, or use the standard macOS CLI installation in
[Installation](../installation.md).

OpenCode's default Build mode cannot confirm Ask or Project folder permissions. Before sending,
configure OpenCode to start in a mode that asks for approval. An already active Plan mode is
accepted for read-only work. RustGIS refuses an unrecognized mode instead of assuming it is safe.

Sign in through the agent's own app or terminal first. The agent uses its own account, limits
and costs. Sending a message starts it. The chat shows the agent's steps and asks for approvals
there. **Access** applies both here and in agent windows. The agent's own shell, files and web
access follow its permissions. You can undo project edits made through RustGIS commands.

When an agent says which models it offers, **Model** shows the one in use and lets you choose
another between messages. A new session starts with the agent's own default.

**Stop** ends the agent session. The next message starts a fresh session. Closing the pane,
switching to another right-hand pane, opening the Project backstage or another project, or
choosing another AI (including **Another AI…**) or route also ends the current agent session.
This keeps an agent from waiting for approvals in a pane you cannot see. **Connect my agent** in
that menu leaves it running and shows its approvals; to end it, go **Back to the conversation** and
click **Stop**. **Turn Off**, on that page while agents are let in, also ends it, and disconnects
every other agent. To return to the
built-in conversation, choose the provider you set up (such as **ChatGPT**) under **AI** if it
isn't already selected. Then choose its provider route under **Using**, where offered, such as
**Your API key** or **Your ChatGPT account**. For example, when **AI** already says **Gemini**,
choose **Your API key** under **Using** to return from Antigravity. goose and OpenCode have no
**Using** row: choose your provider under **AI**. Choosing an agent starts that agent instead.

## Connect my agent

If you already use Claude Code, Codex, Cursor or another agent that speaks MCP, you can keep
using it in its own terminal or app, with its own sign-in, and have it work on the map you have
open. On the desktop, choose **Connect my agent** on the Assistant's first page or in the **AI**
menu at the top of the conversation. If a page to set up an AI opened, click **Back to choices** first. The view has the button that lets agents in (off until you click it), a setup prompt and
the commands to copy, a connection test, and who is connected. **Connected agent access** uses the same Ask, Project
folder and Full access levels as the built-in assistant. It starts at Project folder when no
choice is saved. To go back, choose **Ask** under **Connected agent access**. Full access lasts
until RustGIS closes or you turn agents off. The app shows approvals for connected agents and
file bridge scripts in a separate window. See
[Managing the open desktop app](../mcp.md#managing-the-open-desktop-app).

When one of these agents is installed on your computer, an empty conversation offers to show you
how to connect it. Nothing is turned on for you, and **Not now** keeps the offer from coming back.

The entry isn't in the web app or the phone's touch interface: a web page can't be reached by an
agent on your computer, and the agents don't run on a phone.

## On a phone

In the [touch interface](field-work.md#the-touch-interface) nothing of the assistant shows until
a provider is set up: **Set Up the Assistant**, in the More sheet, chooses the provider, its model
and its key. Then the bar has an **Assistant** button, which opens the conversation in a sheet.
Tap the message box to type in the phone's own text field (with its paste, suggestions and
dictation). Tap **Done** to pick a layer if the draft ends in an `@` mention, then tap **Send**.
The sheet stands half up, to see the map with the conversation, or full for reading and typing.
The arrow beside its **×** switches, and a swipe up or down on its heading moves it a step.
Lowered while the assistant works, a strip over the bar says what it is doing and has **Stop**.
Tap its words to raise the sheet again. Approvals are a card with **Allow** and
**Decline**. The [Access](#access) buttons are above the message box. With Full access, the
sheet shows a warning and **Back to Ask**. The gear in the heading opens settings. Set up ChatGPT
sign-in in the desktop interface.

## Turning the assistant off

The AI Assistant is an [extension](index.md#extensions), on until you turn it off in
**Plugins › Extensions** (on a phone, in the desktop interface). While it is off, its pane, its
buttons and its entries in Command Search, the Keyboard Shortcuts editor, the Quick Access
Toolbar and the macOS menu bar are gone, and `ui.pane.assistant` is refused, from a shortcut you
gave it too. Turning it off stops a request that is running (what it had already done stays, with
Undo as usual; a request already under way may still finish at the provider, a ChatGPT one after
renewing its sign-in, and its reply is dropped), the agent threads it started and a ChatGPT
sign-in under way, and says so in a notice. The
conversation is kept until RustGIS closes and is there when you turn the extension on again. Its
settings, saved keys and sign-in are kept too. The desktop and web apps remember the choice.

It doesn't cover agents and requests of your own: `rustgis-cli ask`, the
[MCP server](../mcp.md) (`rustgis-cli mcp`) and the desktop app's **MCP Relay** command run
either way. If agents were allowed to control RustGIS they still can, as the status bar shows;
click it there to stop them.

## Attaching pictures

A picture can go with a message: a map whose style you want, a screenshot of something that
looks wrong, a photo of a sketch. Click the picture button beside **Send** and choose PNG, JPEG
or WebP files, or, on a computer, paste a picture into the message box. Each shows above the box
with its size until you send the message or take it off with **×**; a message can be pictures
alone. A message takes up to four pictures, each a file of up to 20 MiB and 8,192 pixels a side.
From the command line, add `--image FILE` to `rustgis-cli ask`, up to four times.

Before it is sent, a picture is turned upright when the photo says it was taken on its side, drawn
at most 1,568 pixels on its longest side, and saved again as a JPEG (a PNG when it has transparent
parts). Saving it again leaves out what the file carried besides its pixels, such as where a photo
was taken. The conversation says each picture attached, and the size it was sent at when that is
smaller than the file's. The latest eight pictures go with every request; older ones are replaced
by a line naming them, and so are those in the part of a long conversation that is summarised.
A model that doesn't read images gets the pictures' names instead, and the conversation says so;
switching to a model that reads images afterwards doesn't bring them back. Attach a picture again
when the assistant needs to see it once more.

A picture shows the model what you mean; it doesn't give coordinates. To place a scanned map, use
georeferencing with control points rather than asking the model where things are.

## Choosing a model

On the desktop, click the gear, then **Change** beside **AI** or **Model** (**Model and key** for an AI
with a key); the providers that take a key are under **Use an API key**. In the browser and on a
phone, click the model name or the gear.
The assistant works with:

| Provider | Description | Default model | Key |
| --- | --- | --- | --- |
| Anthropic | Anthropic's own API, from the makers of Claude. API requests aren't used for training; content may be kept for safety checks, with exceptions to the standard 30-day deletion period. | `claude-opus-5-5` | [console.anthropic.com](https://console.anthropic.com/settings/keys), or `ANTHROPIC_API_KEY` |
| OpenAI | OpenAI's own API, from the makers of GPT. API requests aren't used for training by default; abuse monitoring logs may be kept up to 30 days, with legal and safety exceptions. | `gpt-5.5` | [platform.openai.com](https://platform.openai.com/api-keys), or `OPENAI_API_KEY` |
| ChatGPT (sign in) | OpenAI's models, billed to your ChatGPT plan. On a personal plan, ChatGPT's "Improve the model" setting decides whether requests are used for training; Business, Enterprise and Edu plans aren't trained on by default. | the first model in your account’s current catalog | none: **Continue with ChatGPT** to use your ChatGPT plan (desktop app and command line) |
| Google Gemini | Google's own API. With a free key, Google may use requests to improve its products and people may read them; a Cloud project with billing turns that off. In the EEA, Switzerland and the UK, paid-service data terms also cover free use. | `gemini-3.8-flash` | [aistudio.google.com](https://aistudio.google.com/apikey), or `GEMINI_API_KEY` / `GOOGLE_API_KEY` |
| OpenRouter | A US gateway to hundreds of models. OpenRouter doesn't keep request content by default. With Private routing on (the default), RustGIS asks it to skip endpoints that may train on requests. | `openrouter/auto` | [openrouter.ai](https://openrouter.ai/keys), or `OPENROUTER_API_KEY` |
| Ollama (local) | Models you run with Ollama on this computer or a server of your own. Requests go to the server at the chosen address; its models and configuration determine any onward use. | `qwen3` | none; the server from `OLLAMA_BASE_URL` (default `http://localhost:11434`). Signed in with `ollama signin`, it also runs the `:cloud` models it lists |
| OpenAI-compatible | Any service or local server that speaks OpenAI's API. What happens to requests is up to the service at the chosen address. | — | LM Studio, vLLM, llama.cpp…: `OPENAI_COMPATIBLE_BASE_URL` (default `http://localhost:1234/v1`), with an optional `OPENAI_COMPATIBLE_API_KEY` |
| Requesty | A UK gateway to hundreds of models, which can move to another service when one fails. It logs requests up to 30 days by default; you can turn that off for each key. Some upstreams train on requests on paid plans too; Requesty may also train on free-plan requests. | `anthropic/claude-sonnet-5-5` | [app.requesty.ai](https://app.requesty.ai/api-keys), or `REQUESTY_API_KEY`; for the EU, set the **Address** to `https://router.eu.requesty.ai/v1` |
| TrustedRouter | A US gateway to models from many services, run on servers whose software can be checked independently. The gateway doesn't keep request content; each service behind it follows its own policy and may keep or train on requests. | `trustedrouter/auto` | [trustedrouter.com](https://trustedrouter.com), or `TRUSTEDROUTER_API_KEY` |
| Opper | A Swedish gateway to hundreds of models, built for keeping data in the EU. It doesn't store request content by default, but a model name without a route prefix may run outside the EU. | `claude-sonnet-5-5` | [platform.opper.ai](https://platform.opper.ai), or `OPPER_API_KEY` |
| Mistral | Mistral AI's own API, from France. Paid API requests aren't used for training by default; on a free account, turn training off under Privacy in the admin panel. Labs and Preview models may train regardless of that setting. | `mistral-small-2603` | [console.mistral.ai](https://console.mistral.ai/api-keys), or `MISTRAL_API_KEY`; for [EU inference](https://docs.mistral.ai/inference/regional-inference), set **Address** to `https://api.eu.mistral.ai/v1` (supported models only; 10% surcharge) |
| Ollama Cloud | Open models that Ollama runs in its cloud, mainly in the United States and at times in Europe. Ollama says it doesn't store or log prompts and responses and doesn't train on them; it keeps usage metadata. | `gpt-oss:120b` | [ollama.com](https://ollama.com/settings/keys), or `OLLAMA_API_KEY`; model names are the cloud catalog's, without `-cloud` |
| Amazon Bedrock Runtime | Amazon Web Services (US) runs the models. Prompts and replies aren't used to train them. AWS may retain them for abuse checks depending on model and account settings. | `us.amazon.nova-lite-v1:0` | [AWS console](https://console.aws.amazon.com/bedrock/home#/api-keys), `AWS_BEARER_TOKEN_BEDROCK` or [AWS credentials](#amazon-bedrock) |
| Amazon Bedrock Mantle | Amazon Web Services (US) runs the models. Prompts and replies aren't used to train them. AWS may retain them for abuse checks depending on model and account settings. | `openai.gpt-oss-20b` | [AWS console](https://console.aws.amazon.com/bedrock/home#/api-keys), `AWS_BEARER_TOKEN_BEDROCK` or [AWS credentials](#amazon-bedrock) |

Last checked: November 2026. These descriptions apply to the presets' default addresses.
If **Address** is changed, the chosen service's policy applies. These summaries aren't guarantees
against retention required by law or safety investigations. Your account settings and upstream
services can change them. Requests billed to a ChatGPT plan are assumed to follow ChatGPT's data controls,
as OpenAI documents for Codex. See the providers' own policies: [Anthropic](https://privacy.claude.com/en/articles/7996866-how-long-do-you-store-my-organization-s-data),
[OpenAI API](https://developers.openai.com/api/docs/guides/your-data),
[ChatGPT/Codex](https://help.openai.com/en/articles/7730893-data-controls-in-chatgpt),
[Gemini](https://ai.google.dev/gemini-api/terms), [OpenRouter](https://openrouter.ai/privacy),
[Requesty privacy](https://www.requesty.ai/privacy) and [training terms](https://www.requesty.ai/terms), [TrustedRouter](https://trustedrouter.com/privacy),
[Opper](https://opper.ai/security-overview),
[Mistral](https://legal.mistral.ai/terms/commercial-terms-of-service/), and
[Ollama privacy](https://ollama.com/privacy) and [hosting](https://ollama.com/pricing).

The ↻ button lists the provider's models. The provider and model you last chose in the settings
are used at start. Until you choose one, `RUSTGIS_ASSISTANT_PROVIDER` and
`RUSTGIS_ASSISTANT_MODEL` pick them, and otherwise the first provider with a key in the environment
is used (`OLLAMA_API_KEY` alone never selects Ollama Cloud). When none has a key, the desktop shows the ways to use an AI. ChatGPT sign-in is used
only when you choose that provider. Saved settings win over the environment. The **Address**
field changes the endpoint for providers other than ChatGPT; use the OpenAI-compatible API
path (usually `/v1`) for local servers. Models that call tools well give the best results;
small local models may stop early or skip steps.

### Amazon Bedrock

Select **Amazon Bedrock Runtime** for Converse or **Amazon Bedrock Mantle** for
OpenAI Chat Completions. These presets are available on desktop, mobile and
the command line. A Bedrock key alone never selects either provider.

Enter the model ID as AWS gives it. Runtime also accepts an inference profile ID
or ARN. On Runtime, Refresh lists active text models available on demand and
active [inference profiles](https://docs.aws.amazon.com/bedrock/latest/userguide/inference-profiles.html)
for those and other active text models. For a model that requires a profile,
choose the full ID, such as `us.openai.gpt-5.4`. Check the routing scope before
choosing a geographic or global profile. Refresh needs `bedrock:ListFoundationModels`
and uses `bedrock:ListInferenceProfiles` to include profiles. If profile listing
fails or reaches the limit of 100 pages or 2,000 model choices, RustGIS keeps
the available choices and reports the cause, including the HTTP status and
AWS request ID when available. Refresh again or enter a known profile ID
or ARN manually. Mantle uses its own model list.
A listing doesn't guarantee access or support for tools and pictures.
For example, Mantle's `openai.gpt-oss-20b` takes text only. For pictures, try
`openai.gpt-5.4` on Mantle or `us.amazon.nova-lite-v1:0` on Runtime.

On Runtime, `view_map` needs a model that accepts pictures in tool results.
RustGIS offers it for recognized Nova and Claude 3/4 IDs. Other IDs, including
opaque application profile IDs, use text tool results. If you switch to
one of these models, the Assistant tells you when it sends captions for
earlier map pictures. You can still attach a picture to a model that
accepts user images, such as
[GPT-5.4](https://docs.aws.amazon.com/bedrock/latest/userguide/model-card-openai-gpt-54.html).
On Mantle, RustGIS sends the map picture in a separate user message after
the tool's text result, linked by the call ID.

Runtime hides leading thinking and reasoning sections from the answer and
preview. Models that return signed reasoning need their previous messages
unchanged. RustGIS keeps those blocks for the same model and address. Use
**Compact** or start a new conversation before switching away from a signed
conversation. If a long tool run exceeds the model's context and shortening
the unsigned results isn't enough, the run stops. Use **Compact** while idle
to replace the conversation, including signed turns, with a summary of the
visible text.

RustGIS rejects malformed JSON, non-object tool arguments, missing
required fields and duplicate call IDs before running the batch;
individual argument types are still checked when each call runs. A
Runtime stream can retry a temporary capacity or
throttling error before content starts. After content starts, a failed
stream stops without running its calls. Keep the AWS request ID if shown
when reporting an error.

Set the region with `AWS_REGION` or `AWS_DEFAULT_REGION` before starting RustGIS.
The default is `us-east-1`. **Address** overrides the region. Use the corresponding
regional AWS address for each service.

| Provider | Default address | Environment override |
| --- | --- | --- |
| Runtime | `https://bedrock-runtime.us-east-1.amazonaws.com` | `RUSTGIS_BEDROCK_URL` |
| Mantle | `https://bedrock-mantle.us-east-1.api.aws/v1` | `RUSTGIS_BEDROCK_MANTLE_URL` |

Mantle uses `/openai/v1` for hosted GPT-5 and GPT-6 models. Replies stream by
default. Set `RUSTGIS_BEDROCK_STREAM=0` for a single reply.

A Bedrock API key in settings or `AWS_BEARER_TOKEN_BEDROCK` takes precedence.
To use an AWS identity, leave the key empty and unset that variable. Select the
profile with `AWS_PROFILE` (default `default`) and choose one of these modes.

- `RUSTGIS_BEDROCK_USE_AWS_CREDENTIALS=1` signs with `AWS_ACCESS_KEY_ID` and
  `AWS_SECRET_ACCESS_KEY` first. Include `AWS_SESSION_TOKEN` for temporary
  credentials. Without environment keys, RustGIS reads static keys from
  `~/.aws/credentials` and `~/.aws/config`. The profile's endpoint is ignored.
- `RUSTGIS_BEDROCK_USE_AWS_CREDENTIALS=cli` runs
  `aws configure export-credentials --format process` for the selected profile
  on each request. Install AWS CLI v2 and sign in first for SSO or configure
  a role profile for AssumeRole. Use this mode only with a trusted CLI and profile.

Requests can incur charges and send layer names, rows, tool results and
pictures to AWS. Inference profiles can route across regions. Review
[data protection](https://docs.aws.amazon.com/bedrock/latest/userguide/data-protection.html)
and [retention settings](https://docs.aws.amazon.com/bedrock/latest/userguide/data-retention.html)
for each service and region.

### Steps

When the assistant takes several actions in a row, the conversation shows one line for them, such
as **Worked through 16 actions · 2 failed**, with declined ones counted too. While it works, the
line says how many so far and what the latest was. Select the line to see each action, and one of
those to see the call and what came back. Messages, requests for approval, pauses, errors and notes
are never inside it, so a retry or a pause partway through starts a new line. **Show every step**
in the settings (under **Advanced** on the desktop) gives each action a line of its own.

### Long runs

A step is one reply of the model's that uses tools. Where the provider bills each request, a run
pauses after 50 steps, with **Continue** and **Continue and don't pause again**. On a ChatGPT plan,
or with a model on this computer or its network, it goes on until it finishes or you press
**Stop**. **Pause long runs** in the settings (on the desktop, under **Advanced** on the provider's page) changes this for each provider, and **Default** goes back to
pausing by billing. A subagent's steps
count as the assistant's. Any run also pauses when the same call, with the same arguments, fails
three times without working in between. Declining one isn't a failure.

On the command line, a run that pauses ends there. `RUSTGIS_ASSISTANT_PAUSE_AFTER` sets the number
of steps (1 to 10,000), `off` or `default`, for every provider; in the app, a choice in the settings
wins. A value that isn't one of these is said, and the default is used.

### Tokens and effort

After each message, the pane shows the tokens its requests took, subagents' included (agent
threads on this computer bill their own and aren't counted), as the
provider counts them. Tokens in are counted for every request, so a long run counts the
conversation many times, though providers usually charge less for what they had cached. Nothing
is shown for a server that doesn't report them, and "at least" when some of a message's requests
didn't. **Show the tokens each message uses** in the settings (under **Advanced** on the desktop) turns the line off. A message sent while an earlier one
was never answered, or after Compact, goes with it and is counted with it.

With a ChatGPT sign-in, **Effort** sets how much the model thinks before it answers, where the
model offers a choice: `medium` unless you choose, or the model's first level when it has no
`medium` (and `medium` when the catalog lists none). `RUSTGIS_ASSISTANT_EFFORT` sets it for the app and the command line until one is chosen
in the settings; a level the model doesn't list isn't sent, and the command line says so.

### OpenRouter private routing

**Private routing** is on by default for OpenRouter. Every chat request, including summaries
and subagent requests, sends `provider: {"data_collection": "deny"}` to exclude endpoints that
collect request data. This uses [OpenRouter's routing policy](https://openrouter.ai/docs/guides/routing/provider-selection);
it isn't a guarantee of upstream compliance or the separate zero data retention option.
If no endpoint satisfies the policy, the refusal points to this checkbox. On the desktop it is under
**Advanced** on the OpenRouter page: click the gear, then **Change** beside **Model and key**. Turning it off
allows more endpoints under your OpenRouter account settings; some may keep or train on requests.
The model list is unchanged, so a listed model may have no eligible endpoint.

Changing this setting stops the current run, including a delegated subagent, so subsequent
requests use the new policy. A request already sent may still finish at the provider.
The setting is saved for OpenRouter alone. On the command line, set
`RUSTGIS_OPENROUTER_DATA_COLLECTION=allow` to turn the filter off; other values keep it on.
Other providers' requests are unaffected. The filter goes with the OpenRouter preset, also when
its **Address** is changed: a server other than OpenRouter that refuses unknown fields may reject
requests; turn Private routing off for it.

### Signing in with ChatGPT

With a ChatGPT plan you can use the assistant without an API key, through OpenAI's
[Sign in with ChatGPT for open-source apps](https://developers.openai.com/siwc/token-sharing-open-source).
Choose **Sign in with ChatGPT** (on a phone, **ChatGPT (sign in)**) and click **Continue with
ChatGPT**: your browser opens OpenAI's
sign-in page, where you approve RustGIS using your plan (the first time, OpenAI registers RustGIS
as an app of your account; you can rename it there). Afterwards the Assistant's ChatGPT page shows the account's
email, **Using ChatGPT plan**, and a **Weekly usage** link to
[your ChatGPT usage settings](https://chatgpt.com/settings/usage?tab=overview), where you can see and limit
what RustGIS uses or disconnect it. **Sign out**, there and on the desktop in **Assistant settings**,
clears local tokens and attempts to revoke the remote session. If OpenAI does not confirm revocation,
RustGIS says so; disconnect RustGIS in ChatGPT settings to ensure that remote access ends. The
registration remains for signing in again.
The account picker (on the desktop, under **Advanced** on the ChatGPT page) retains separate
registrations, even when their emails match. **Use another
account** adds a registration; choose an existing one to reuse its issued client ID. **Remove
account** signs the selected one out and forgets it. From the command line:

```sh
rustgis-cli ask --login                 # continue with ChatGPT in the browser
rustgis-cli ask --login --another-account  # or register RustGIS for another account
rustgis-cli ask --sample --provider chatgpt "Zoom to Tokyo"
rustgis-cli ask --accounts              # list saved registrations
rustgis-cli ask --account oaiapp_...      # select one by its issued client id
rustgis-cli ask --login --account oaiapp_... # reauthorize that registration
rustgis-cli ask --remove-account oaiapp_...  # sign out and forget it
rustgis-cli ask --logout
```

The model catalog loads after sign-in, on startup when signed in, and when switching to this
provider or another account. The first model is chosen when the current one is not offered.
The ↻ button reloads the catalog. The CLI uses the catalog's first model unless `--model` or
`RUSTGIS_ASSISTANT_MODEL` is set. While waiting for sign-in, **Open browser again** and
**Copy sign-in link** let you recover a closed tab or failed browser launch. Requests go to the OpenAI API (`https://api.openai.com/v1/responses`) and use
your plan's usage; when a limit is reached, the assistant says so and points to the usage settings.
Signing in needs the desktop app or the command line (it runs a short-lived server on
`127.0.0.1`, port 1455 when it's free, for the browser to return to); the web app doesn't offer it.

Live testing of this integration was limited to a **ChatGPT Pro account on Windows 11**.
Plus, Team/Business, Enterprise and Edu accounts, macOS and Linux have not been live-verified.
Plan usage limits and model catalogs depend on the selected account and workspace.
Team/Business, Enterprise and Edu workspace policy may block plan usage.

Weekly usage opens ChatGPT's settings page. RustGIS does not show a live percentage: there is
no documented usage endpoint, and the tested live responses supplied no rate-limit headers.

## Looking at the map

The assistant can call `view_map` to see the map as a picture: the current view drawn offscreen,
1024 × 640 pixels unless it asks for another size, as the MCP server's tool of the same name
draws it. It changes nothing. Each request carries the two latest pictures; older ones are
replaced by a line saying they're no longer attached. When the provider refuses images (an
Ollama model without vision, say), the request is sent again without them, and from then on
`view_map` tells that model it doesn't read images.

`view_map` can also show a layout's page (`layout`, by name), and a closer look at part of the
page or the map (`region`: millimetres on a page, degrees on the map), drawn at full detail rather
than cut out of a smaller picture, so the assistant can read small text, a legend's rows or a
label at the frame's edge. What drawing it said, such as a text cut off at the page's edge, comes
with the picture.

## Tool output limits

The assistant can `search_docs` and `read_doc` to look up RustGIS features and commands.
Each tool result defaults to an estimated **10,000 tokens**, following
[Codex's default output budget](https://github.com/openai/codex/blob/main/codex-rs/core/src/tools/handlers/shell_spec.rs).
A result is capped at an absolute **24,000 tokens**. Like
[Codex's truncation utilities](https://github.com/openai/codex/blob/main/codex-rs/utils/output-truncation/src/lib.rs),
the budget uses a byte-based estimate (four UTF-8 bytes per token), rather than an exact tokenizer.
It includes JSON escaping and truncation metadata. This bounds individual results, not the
entire conversation or all results from a batch.

`RUSTGIS_ASSISTANT_TOOL_OUTPUT_TOKEN_LIMIT` changes the requested per-tool budget; it cannot
bypass the 24,000-token ceiling. Embedding callers can set `Config::tool_output_token_limit`.
MCP uses the 10,000-token default.

Oversized successful results return an explicit, bounded text preview inside valid JSON, preserving the
beginning and end; ask for fewer rows or a narrower search to get complete structured data.
Documentation reads preserve complete lines and return `next_offset` when more remain: call
`read_doc` again with the same page/section and that `offset`. `limit` defaults to 2000 lines,
following [Pi's line-oriented read convention](https://github.com/badlogic/pi-mono/blob/main/packages/coding-agent/src/core/tools/read.ts).
Invalid offsets (including zero, negative numbers, fractions and strings) return an error.
Tiny output budgets use minimal truncation metadata or a diagnostic string prefix rather than
returning bare `null`; extremely small budgets can only retain an abbreviated marker.
Reading a section avoids loading an entire page. A single line that cannot fit produces an
explicit error rather than silently skipping text.

Nested tool results are checked for runtime login bindings through 16 levels. Deeper containers
are withheld, with one notice reporting their count and the depth limit to the assistant and
the app. This does not turn a successfully executed command into a failure.

## Skills

Skills are instructions for a kind of task. The assistant sees only each skill's name and a
line on when to use it, and reads its instructions on demand, so skills cost little until used.
Loaded instructions share the configured tool-output budget; oversized results are explicitly
marked as truncated. Split long skills or raise that limit (up to its existing ceiling) when
complete instructions do not fit. RustGIS comes with these:

| Skill | For |
| --- | --- |
| `thematic-map` | Styling a layer by its data (graduated colours, categories, proportional symbols), labelling it and exporting the map |
| `explore-data` | What's in a layer: fields, value ranges, top records, counts, filters and summary statistics |
| `print-layout` | A page layout with a map frame, title, legend, north arrow and scale bar, exported to PDF or PNG |
| `poster-map` | A striking map for a post, slide or wall: an infographic that states a finding with figures and a chart, or a minimal art print |
| `geoprocessing` | Running and chaining tools: buffer, clip, erase, dissolve, select by location, summarize within |
| `raster-analysis` | Spectral indices (NDVI, NDWI, NBR), change between two dates, slope and hillshade, and statistics per polygon, on rasters from files or STAC |
| `add-data` | Adding files, web addresses, DuckDB SQL queries, databases, STAC catalogs and Overture Maps |
| `share-web-map` | Sharing the map or a layer as files that work without a server: a web map, a web layer, a style, an image |

On the desktop, the settings' **Skills** list (under **Advanced**) shows every skill and where it comes from,
with a switch to turn each one on or off:

- **Built in**: the skills above.
- **Plugins**: skills a plugin carries, named `<plugin>:<skill>`, while the plugin is enabled
  (see [Plugins](../plugins.md#skills)).
- **Yours**: on the desktop, **Add skill…** adds a `SKILL.md`, a skill's folder, a folder of
  skills or a `.zip` of them. They are kept in the `skills` folder of the app's settings folder
  (**Open folder**), and **Remove** deletes one's `SKILL.md` (files you keep beside it stay). A skill of yours replaces a built-in one of the
  same name.
- **Shared**: skills in `~/.agents/skills`, where other AI agents keep theirs. They are listed
  but off until you turn them on, since they were written for other tools.

A skill's description and instructions reach the model as instructions you trust, like a message
of your own, so turn on only skills you trust. Whatever a skill says, the commands that need your
approval (files, the network, plugins) still ask.

A skill is a folder holding `SKILL.md` in the [Agent Skills](https://agentskills.io) format: front
matter giving its `name` (lower-case letters, digits and hyphens) and a `description` that says
when to use it, then the instructions in Markdown. Each `SKILL.md` is at most 64 KiB; the
assistant reads only that file, and importing a folder or ZIP does not copy its other files.
Descriptions can be single-line values or indented blocks introduced by `>` or `|`.
For a description spanning several lines, use a block; plain multiline YAML values are not supported.

```markdown
---
name: flood-map
description: Map flood depth and extent from a depth raster and the river network.
---

# Flood map

1. ...
```

From the command line:

```sh
rustgis-cli skills                      # every skill, where it comes from, and whether it's on
rustgis-cli skills add ./flood-map      # a SKILL.md, a folder or a .zip
rustgis-cli skills disable explore-data # enable / disable / remove <name>
```

### Skill folders and ZIP names

Skill folders may be symbolic links, including shared `~/.agents/skills` folders. Enabling a
shared skill trusts the instructions at that linked location; shared skills are off by default.
The `SKILL.md` file itself must be a regular file, not a symbolic link. Removing one of your
skills removes its `SKILL.md`, including from a linked folder's target; it does not remove the
folder link or other files.

ZIP imports recognize `SKILL.md` regardless of letter case and accept slash or backslash path
separators. Paths that collide after separator/case normalization are refused. Nested skills
remain part of their containing skill. Entries are read in memory, never extracted as paths.
The ZIP dependency is native-only; browser builds do not include the installer.

Skill front matter supports top-level `name` and `description` fields, plain or single/double-
quoted one-line values, and indented `>`/`|` description blocks (joined into one line). This
reader implements those forms rather than full YAML: trailing inline comments, multiline
quoted scalars, escapes, anchors and advanced block modifiers are not interpreted. Keep
comments on their own lines and put literal `#` text inside the intended value. Descriptions
are collapsed to one whitespace-separated line before catalog insertion. On Windows, reserved
device names such as `con`, `nul`, `com1` and `lpt1` cannot be installed; rename the skill.
Unknown-name errors show up to 20 names; Settings shows the full available list.

An archive with `SKILL.md` at its root represents that one outermost skill: nested `SKILL.md`
files belong to its examples/references and are not installed separately. To import several
skills, put each in a sibling folder and omit a root `SKILL.md`. A failure during the final
rename phase can leave earlier skills installed; the error names those completed installs.

## Subagents

For a self-contained task, the assistant can use `delegate` to start a fresh conversation
with the same provider and model, acting on the same project. The subagent receives the task,
not the whole conversation, and returns a short report. Its tool calls appear in the main
transcript, and what the [access level](#access) asks about still needs approval. It inherits the
level and the conversation's exact-command approvals. The assistant can delegate this way
without a local coding agent. Background threads use the agents described below.

## Agents on this computer

On the desktop, the assistant can hand a task to a coding agent you already have, such as Claude
Code, Codex, Gemini CLI, GitHub Copilot CLI, Cursor, OpenCode or goose. RustGIS talks to it through the
[Agent Client Protocol](https://agentclientprotocol.com) (ACP), as code editors do. The agent
works on the map open here through RustGIS's tools, and with its own: calling a web API RustGIS
doesn't have, running a script, writing files. It suits tasks RustGIS's own tools can't do.

It is off until you turn it on: in the settings, under **Advanced**, open **Agents on this
computer** and tick **Let the assistant hand tasks to agents on this computer**. The settings list the agents found. Starting a task or sending a follow-up waits for your approval in the assistant, unless **Agent access** is set to **Full access**. Then ask, for example: "Have Claude Code
fetch the USGS stream gauges in Texas and add them to the map."

- **It works in the background.** The assistant hands over the task and carries on talking with
  you. A small window shows what the agent says and does until it finishes; its report then
  comes back into the conversation, and the assistant tells you what came of it. Several agents
  can work at once, each in a thread of its own (`codex-1`, `claude-code-2`…), listed above the
  message box with **Show**, **Hide** and **×** to close one.
- **Threads take follow-ups.** A thread that has finished waits for more, with what it did in its
  context: "Now colour the gauges by flow" goes to the same agent. Threads end with **New
  conversation**, when you close them, or after half an hour of waiting.
- **You approve what it does.** Each action the agent asks to take (a command, a web request, a
  file it writes) waits for **Allow**, **Always allow** (when the agent offers it) or
  **Decline** in its window. **Allow** never becomes a persistent approval: if no once-only
  option exists, use the explicitly labelled **Always allow** or decline. **Agent access**
  at **Full access** automatically accepts requests that offer one-time approval and selects
  the agent's full-access mode where available. Choose it only for an agent you trust.
  At **Ask** or **Project folder**, RustGIS confirms an asking or read-only mode before starting
  a task. Changing away from Full access during a turn that bypasses approvals cancels the turn
  and requests an asking mode where available. Cancellation cannot recall actions the agent
  already performed. An agent's own shell, files and web access follow that agent's permissions.
- **RustGIS checks its own tools.** Agent windows use the same [access levels](#access) for
  RustGIS actions as the built-in assistant, start at Project folder when no choice is saved,
  and remember their own choice. To go back, choose **Ask** under **Agent window access** in
  Assistant settings. An action that needs approval appears in its agent window. Approval
  applies to the exact MCP message and the agent's run. Requests that expire or whose agent
  ends never run.
- **Its work is kept.** Each task gets a folder in `Documents/RustGIS/Agent work`, and what the
  agent adds to the map comes from there. The assistant's reply names the folder.
- **Its relay token carries its thread's permission.** It reaches the map through the MCP relay
  with a token of its own, which RustGIS revokes when the thread ends. **Stop** in its window, or
  **×** in the list, revokes its token immediately and terminates its live process tree on a
  background thread. A reaped leader's old process ID is never signalled.
- **No console windows.** On Windows, agents start without a terminal window; their window in
  RustGIS shows what they do.
- **Signing in is the agent's.** The agent uses its own account and sign-in. If it isn't
  signed in, sign in with it once (for example, `codex login`).
- **Claude Code and Codex need Node.js.** They speak ACP through an adapter
  (`@agentclientprotocol/claude-agent-acp`, `@agentclientprotocol/codex-acp`), which `npx`
  downloads from npm the first time, at the version RustGIS names. Agents with ACP built in
  need nothing more. The web app doesn't offer agents.

## Privacy

Assistant requests go directly to the provider and address you chose, using your API key or
ChatGPT sign-in. They carry your messages, the map's layer names, fields and extent, tool
results such as rows the assistant reads, the pictures you attach to a message, and, when the
assistant calls `view_map`, a picture of the map, basemap tiles included. Local agents use their own providers and tools,
with their own data handling. A key typed in the settings is used for the session only unless
you tick **Remember the key on this computer**. On the desktop, this saves it in the system
keychain (macOS Keychain, Windows Credential Manager, or the Secret Service on Linux); on
Android, it is encrypted with a key the Android Keystore holds. Clearing
the key or unticking **Remember** deletes the saved key; a failed deletion is shown in settings.
Keys from the environment are never saved. If the keychain is unavailable, locked, or access
is refused, a new key stays in memory for this session and the settings explain why it was not
remembered. On upgrade, an existing keychain key takes precedence over an old key in the
preferences; otherwise the app moves the old key into the keychain. The plaintext preference
is cleared only after the keychain key is read or the old key is saved successfully. If either
operation fails, the old preference is retained and the unencrypted-storage
warning stays visible. In the web app, **Remember** still saves the key unencrypted in the
browser's storage, with a note in settings.
A ChatGPT sign-in's refresh token is kept in the system keychain, never in the preferences or a
project file, and no token is ever logged. The short-lived access token stays in the memory of the
RustGIS window that got it, so each time RustGIS starts it renews the sign-in once before its first
request; after a restart, the browser may ask you to choose the account again when you sign in.
`chatgpt-auth.json` in the app's settings folder keeps only the saved accounts (their client id,
account, email, permissions, when the tokens expire, and which one is selected), no token. A
sign-in from an earlier version, whose tokens are in that file, keeps working: they move to the
keychain the first time they are used, and leave the file only once the keychain has taken them.
If the keychain is unavailable, they stay in the file until it is, and the settings say so. A new
sign-in the keychain can't take lasts until RustGIS closes and is never written to the file; the
settings say it won't be remembered, and it never replaces a sign-in the keychain still holds for
that account. **Sign out** revokes the session at OpenAI and deletes its token; if the keychain
can't be read, you are still signed out on this computer, and the settings say the session
couldn't be ended at OpenAI. **Remove account** also forgets the account, once any keychain item it
had is deleted: while the keychain can't be read or can't delete it, removal refuses, so no token
is left behind in it. Without `--use-saved-secrets`, the command line has no keychain (it uses a
sign-in from an earlier version still in the file), so its sign-ins last for the command only,
and it can't use, sign out or remove an account whose token is in the keychain. With the flag,
it uses the keychain as the app does. Python's `Session(use_saved_secrets=True)` similarly opts
connection commands into the system store; it does not add an assistant API. The ChatGPT
provider's address is fixed, so only the
OpenAI API receives the tokens. Renewals are serialized across RustGIS processes (a refresh token
can be used only once), and the keychain is read under the same lock.
Plain HTTP is only used for servers on your computer or local network.

In the web app, the browser calls the provider directly. Anthropic, OpenAI, Gemini,
OpenRouter, Requesty, TrustedRouter, Opper and Mistral accept that; a local Ollama server must allow the page's origin
(`OLLAMA_ORIGINS=https://web.rustgis.app ollama serve`). Ollama Cloud refuses requests from
web pages, so the web app doesn't list it: use its models there through a local Ollama server
signed in with `ollama signin`.

## Retries and long conversations

The assistant stops after 16 rounds of tool use per message, shared with subagents. Provider
retries and conversation summaries are separate. Reply "continue" to go on.

RustGIS first trims older tool results and reasoning when the conversation grows too large.
If that is not enough, or the provider rejects the context length, it asks the same model to
summarize earlier turns. **Compact** requests this explicitly while the assistant is idle;
**New conversation** clears the chat and its remembered approvals and ends local-agent
threads, without resetting the map.

Live streaming text is available on the desktop. The browser currently buffers the complete
response (up to the response limit, 64 MiB for SSE) before displaying it; it has no live streaming
preview. Cross-origin retry timing headers are available only when the provider exposes them
through CORS; otherwise ordinary backoff applies.

A failed compaction shows an error and keeps the original conversation, then stops. It does not
retry continuously in the background. Sending another message or pressing Compact explicitly
tries again; if the history still cannot fit, use New conversation or choose another model.

Connection failures and explicit provider overload/rate-limit failures are retried at most three
times, including errors reported inside an HTTP-200 stream. The failed reply and its preview
are discarded before retrying; no tool calls from it run. Usage limits, authentication failures,
browser fetch failures (which can be permanent CORS refusals), timeouts and interrupted streams
without an explicit retryable provider error stop without
replay. Stop cancels a pending retry.

Summary requests have a total input bound, retaining the newest history if older text must be
omitted. If the provider rejects a summary as too long, RustGIS halves that bound and tries again,
down to 1,024 bytes; further failure stops and preserves the original conversation. This learned
bound lasts for the conversation. A cut, refused or failed summary never replaces history.
The summariser treats retrieved text as data, not instructions. Internal summary markers in user messages are escaped in model
input; the visible transcript keeps the user's exact text.

Background agent reports are quoted as untrusted data, with markup escaped and the report
payload constrained by the configured tool-output budget. The main assistant uses observations
relevant to your task, rather than treating a report as a new user instruction.

ACP input uses a bounded background writer queue, so a stalled agent cannot block permission
buttons or follow-up submission. Queue overflow reports an error instead of blocking. On Linux
and macOS, an exited leader is observed without reaping until cleanup; its reserved identity
lets Stop terminate surviving process-group descendants before finally reaping the leader.

Exact approvals can follow an ordered activation of an existing map: later default layers use
that map's normal selection rules. Layer identities include their owning map, even when two
maps use the same numeric layer ids. A later step after a map creation, duplication, removal or
rename cannot yet be frozen without running the change, so an exact approval refuses that
combined request. Split it into requests, or perform the map change yourself first. Ordinary
native commands and already allowed execution keep their existing behavior.
