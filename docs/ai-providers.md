# AI text providers (v0.80.0)

Semauri can now send text prompts to real language models using existing typed
`connect language model`, `prompt`, and bounded `compose agent` / `ask` expressions.
The deterministic `local/*` simulator remains unchanged and needs no credentials.

| Identifier example | Host | Environment variable |
| --- | --- | --- |
| `openai/gpt-4o-mini` | OpenAI Chat Completions | `OPENAI_API_KEY` |
| `anthropic/claude-sonnet-4-6` | Anthropic Messages | `ANTHROPIC_API_KEY` |
| `gemini/gemini-2.5-flash` | Google Gemini generateContent | `GEMINI_API_KEY` |
| `ollama/llama3.2` | Ollama at 127.0.0.1:11434 | None |

Model names are examples, not an availability guarantee: select a text-capable
model enabled in your provider account. Ollama must be installed, running and
have the selected model downloaded (for example, `ollama pull llama3.2`).
Set the corresponding key in the process environment using your shell or
secret manager; never put a real key in a `.suri` file or commit it.

```text
cap ai requests to 1.
bound ai prompts to 1000 characters.
restrict ai outputs to 4000 characters.
let model be connect language model "ollama/llama3.2".
let answer be prompt model with "Explain Semauri in one sentence.".
print answer.
```

```sh
semauri check examples/ai_provider_text.suri
semauri effects examples/ai_provider_text.suri
semauri run examples/ai_provider_text.suri --allow model_load --allow network --allow model_inference
```

An agent additionally requires `tool_execution` under the existing effect
contract, although this version does not dispatch external tools:

```text
cap ai requests to 2.
let model be connect language model "ollama/llama3.2".
let assistant be compose agent using model system "Answer briefly." max 2 turns.
let answer be ask assistant with "What is static typing?".
print answer.
```

## Safety and limits

- Compilation, inspection and model-handle creation do not contact providers
  or read credentials. Inference runs only after existing effect checks.
- Hosted prompts leave the machine and may incur charges. Request budgets
  count attempts, not money; use provider-side spending controls too.
- Hosted requests use fixed HTTPS destinations and verified TLS. Ollama uses
  a fixed loopback HTTP endpoint. Semauri does not configure arbitrary URLs
  or follow redirects; the independently operated Ollama server may have
  its own external integrations.
- Input text plus system context and the raw response each have a 1 MiB
  byte limit. Each request asks for at most 1024 output tokens; connection
  timeout is 10 seconds, request timeout is 60 seconds. An explicit character
  output limit is additionally checked before returning or caching a result.
- The default is one attempt. `reattempt ai requests N attempts.` permits
  up to two additional retries for HTTP 429, 502, 503 or 504, with short
  backoff. Each attempt consumes the existing request budget. Ambiguous
  transport failures are not automatically retried.
- Provider error bodies and credentials are not returned in diagnostics.
  Successful text is application data; it can contain sensitive or unsafe
  content. Validate it before using it; existing JSON schema validation works
  on AI responses. Caches are per-run and opt-in.
- Agent system context is sent separately from user input; each ask is
  stateless with respect to conversation history. Bounded turns still apply.
- No external vision, embeddings, tool dispatch, streaming, fallback chains
  or token/currency accounting in this release.

API references: [OpenAI](https://platform.openai.com/docs/api-reference/chat/create),
[Anthropic](https://docs.anthropic.com/en/api/messages),
[Gemini](https://ai.google.dev/api/generate-content),
[Ollama](https://docs.ollama.com/api/chat).
