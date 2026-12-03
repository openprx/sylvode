import { useParams } from "@solidjs/router";
import type { JSX } from "@solidjs/web";
import { createSignal, For, onSettled, Show } from "solid-js";
import { ErrorNotice } from "../components/error-notice";
import { FieldInput } from "../components/field-input";
import { FieldValue } from "../components/field-value";
import { focusFirstInvalid } from "../components/layout/layout-form";
import type { ListStatus } from "../components/list-state";
import { PageTitle } from "../components/page-title";
import { RecordTable } from "../components/record-table";
import { Button, FieldLabel, Modal, NativeSelect } from "../components/ui";
import { createCountdown } from "../lib/countdown";
import { type Failure, failureMessage, failureOf, waitSeconds } from "../lib/errors";
import { writeValue } from "../lib/fields/commerce";
import { issueMessage, verdictMessage } from "../lib/fields/messages";
import { isBlockedType, isEditableType } from "../lib/fields/types";
import { validateField } from "../lib/fields/validate";
import { bindingLabel } from "../lib/i18n";
import { fieldIssues, issueField } from "../lib/site/client";
import { ManifestGate, useSite } from "../lib/site/store";
import type { Manifest, Paginated, SiteField, SiteRecord } from "../lib/site/types";

const PER_PAGE = 20;

function Operator(props: { binding: string; manifest: Manifest }): JSX.Element {
  const site = useSite();
  const info = props.manifest.bindings.find((item) => item.key === props.binding);
  const title = () => bindingLabel(info, props.binding, site.locale);
  const readKeys = new Set(info?.operator?.read_fields ?? []);
  const updateKeys = info?.operator?.update_fields ?? [];
  const sortKeys = info?.operator?.sort_fields ?? [];

  const [fields, setFields] = createSignal<SiteField[]>([]);
  const [result, setResult] = createSignal<Paginated<SiteRecord> | null>(null);
  const [page, setPage] = createSignal(1);
  const [sort, setSort] = createSignal<string | undefined>(undefined);
  const [filter, setFilter] = createSignal<{ field: string; value: string } | null>(null);
  const [status, setStatus] = createSignal<ListStatus>("loading");
  const [message, setMessage] = createSignal("");
  const [editing, setEditing] = createSignal<SiteRecord | null>(null);
  const [edits, setEdits] = createSignal<Record<string, unknown>>({});
  const [issues, setIssues] = createSignal<Record<string, string>>({});
  const [saveError, setSaveError] = createSignal<Failure | null>(null);
  const countdown = createCountdown();
  let editForm: HTMLFormElement | undefined;
  const [saving, setSaving] = createSignal(false);

  const filterField = () => fields().find((field) => field.type === "single_select");

  const loadFields = async () => {
    if (fields().length > 0) return;
    const response = await site.client.fields(props.binding);
    setFields(() => response.fields.filter((f) => readKeys.has(f.key)));
  };

  /** Fields and one page of records; the list is `ready` only when both arrived. */
  const load = async (next = page()) => {
    const current = filter();
    if (!result()) setStatus("loading");
    try {
      await loadFields();
      const data = await site.client.listRecords(props.binding, {
        page: next,
        per_page: PER_PAGE,
        ...(sort() ? { sort: sort() as string } : {}),
        ...(current?.value ? { filter: { [current.field]: current.value } } : {}),
      });
      setResult(() => data);
      setPage(next);
      setMessage("");
      setStatus("ready");
    } catch (error) {
      setMessage(failureMessage(site.t, failureOf(error)));
      setStatus("failed");
    }
  };

  onSettled(() => {
    if (!info?.operator) return;
    void load(1);
  });

  const retry = () => {
    setResult(() => null);
    void load(page());
  };

  const toggleSort = (field: string) => {
    setSort((current) => (current === field ? `-${field}` : field));
    void load(1);
  };

  const open = (record: SiteRecord) => {
    setEditing(() => record);
    setEdits(() => ({}));
    setIssues(() => ({}));
    setSaveError(() => null);
  };

  const editable = () =>
    fields().filter((field) => updateKeys.includes(field.key) && isEditableType(field.type));
  const readOnly = () =>
    fields().filter((field) => !updateKeys.includes(field.key) && !isBlockedType(field.type));
  const currentValue = (key: string) => {
    const changed = edits();
    return key in changed ? changed[key] : editing()?.values[key];
  };

  const save = async (event: SubmitEvent) => {
    event.preventDefault();
    const record = editing();
    if (!record) return;
    const hints: Record<string, string> = {};
    for (const field of editable()) {
      if (!(field.key in edits())) continue;
      const verdict = validateField(field, edits()[field.key]);
      if (verdict) hints[field.key] = verdictMessage(site.t, site.locale, verdict);
    }
    setIssues(() => hints);
    if (Object.keys(hints).length > 0) return focusFirstInvalid(editForm, Object.keys(hints));
    setSaving(true);
    setSaveError(() => null);
    try {
      await site.client.update(
        props.binding,
        record.id,
        Object.fromEntries(
          editable()
            .filter((f) => f.key in edits())
            .map((f) => [f.key, writeValue(f, edits()[f.key], record.values[f.key], true)]),
        ),
        record.updated_at,
      );
      setEditing(() => null);
      await load();
    } catch (error) {
      const next: Record<string, string> = {};
      for (const issue of fieldIssues(error)) {
        const key = issueField(issue);
        if (key) next[key] = issueMessage(site.t, site.locale, issue);
      }
      setIssues(() => next);
      if (Object.keys(next).length > 0) {
        focusFirstInvalid(editForm, Object.keys(next));
      } else {
        const failure = failureOf(error);
        setSaveError(() => failure);
        const wait = waitSeconds(failure);
        if (wait > 0) countdown.start(wait);
      }
    } finally {
      setSaving(false);
    }
  };

  const pages = () => Math.max(Math.ceil((result()?.total ?? 0) / PER_PAGE), 1);

  return (
    <section class="flex flex-col gap-4" data-view="operator">
      <PageTitle title={title()} />
      <h1 class="text-page font-semibold m-0">{title()}</h1>
      <Show
        when={info?.operator}
        fallback={<p class="text-secondary m-0">{site.t("op.noAccess")}</p>}
      >
        <Show when={updateKeys.length === 0}>
          <p class="text-secondary m-0">{site.t("op.readOnly")}</p>
        </Show>
        <Show when={filterField()}>
          {(select) => (
            <NativeSelect
              inline
              label={select().label}
              emptyLabel={site.t("op.all")}
              value={filter()?.value ?? ""}
              options={(select().options ?? []).map((option) => ({ value: option, label: option }))}
              onChange={(value) => {
                setFilter(() => ({ field: select().key, value }));
                void load(1);
              }}
            />
          )}
        </Show>
        <RecordTable
          binding={props.binding}
          fields={fields()}
          rows={result()?.items ?? []}
          locale={site.locale}
          empty={site.t("op.empty")}
          status={status()}
          failedMessage={message()}
          onRetry={retry}
          sort={sort()}
          sortFields={sortKeys}
          onSort={toggleSort}
          {...(updateKeys.length > 0 ? { onRowClick: open } : {})}
        />
        <Show when={pages() > 1}>
          <div class="flex items-center gap-3">
            <Button
              variant="secondary"
              size="sm"
              disabled={page() <= 1}
              onClick={() => void load(page() - 1)}
            >
              {site.t("op.prev")}
            </Button>
            <span class="text-secondary text-small">
              {site.t("op.page", { page: page(), pages: pages() })}
            </span>
            <Button
              variant="secondary"
              size="sm"
              disabled={page() >= pages()}
              onClick={() => void load(page() + 1)}
            >
              {site.t("op.next")}
            </Button>
          </div>
        </Show>
      </Show>
      <Modal
        open={editing() !== null}
        onOpenChange={(next) => !next && setEditing(() => null)}
        title={editing()?.title ?? site.t("op.edit")}
        footer={
          <>
            <Button variant="secondary" type="button" onClick={() => setEditing(() => null)}>
              {site.t("op.close")}
            </Button>
            <Button
              type="submit"
              form="operator-edit"
              disabled={countdown.left() > 0}
              busy={saving()}
              busyLabel={site.t("op.saving")}
            >
              {site.t("op.save")}
            </Button>
          </>
        }
      >
        <form
          id="operator-edit"
          class="flex flex-col gap-3"
          onSubmit={save}
          novalidate
          data-view="operator-edit"
          ref={(element) => {
            editForm = element;
          }}
        >
          <For each={readOnly()}>
            {(field) => (
              <div class="flex flex-col gap-1">
                <FieldLabel>{field.label}</FieldLabel>
                <FieldValue
                  type={field.type}
                  targetBindings={field.target_bindings}
                  value={editing()?.values[field.key]}
                  locale={site.locale}
                />
              </div>
            )}
          </For>
          <For each={editable()}>
            {(field) => (
              <FieldInput
                field={field}
                idPrefix="op"
                value={currentValue(field.key)}
                error={issues()[field.key]}
                onChange={(value) => setEdits((current) => ({ ...current, [field.key]: value }))}
              />
            )}
          </For>
          <Show when={Object.values(issues()).some(Boolean)}>
            <p class="m-0 text-small text-danger" role="alert">
              {site.t("form.fixFields")}
            </p>
          </Show>
          <Show when={saveError()}>
            {(failure) => (
              <ErrorNotice
                failure={failure()}
                liveSeconds={failure().retryAfter !== undefined ? countdown.left() : undefined}
              />
            )}
          </Show>
        </form>
      </Modal>
    </section>
  );
}

/** Operator list and update view of one binding (`scope: all`, update fields of the projection). */
export default function OperatorRoute(): JSX.Element {
  const params = useParams();
  return (
    <ManifestGate>
      {(manifest) => (
        <Show when={params.binding} keyed>
          {(binding) => <Operator binding={binding} manifest={manifest} />}
        </Show>
      )}
    </ManifestGate>
  );
}
