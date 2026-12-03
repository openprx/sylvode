/** Wire types of the site API `/api/site/v1/{slug}` (contract C3 section 6). */

import type { LayoutSpec } from "../layout/types";

export type I18nText = Record<string, string>;
export type SiteAudience = "visitor" | "operator";
export type SiteRole = "operator" | "editor";

export interface SiteInfo {
  slug: string;
  title: string | I18nText;
  theme?: string | null;
}

export interface SiteOperator {
  user_id: string;
  display_name: string;
  role: SiteRole;
}

export interface ManifestPage {
  route: string;
  audience: SiteAudience;
  /** Navigation entry; null hides the page from the menu. Shape `{label?, position?}` or a label. */
  nav: { label?: string | I18nText; position?: number } | string | I18nText | null;
  layout_key: string;
}

export interface ManifestBinding {
  key: string;
  title?: string | I18nText;
  visitor: {
    scope?: string;
    can_submit?: boolean;
    read_fields: string[];
    submit_fields: string[];
    filter_fields?: string[];
    sort_fields?: string[];
  };
  operator: {
    read_fields: string[];
    update_fields: string[];
    filter_fields?: string[];
    sort_fields?: string[];
  } | null;
}

export interface Manifest {
  site: SiteInfo;
  visitor_account?: boolean;
  visitor_email?: string | null;
  operator: SiteOperator | null;
  pages: ManifestPage[];
  bindings: ManifestBinding[];
}

export interface PageResponse {
  route: string;
  audience: SiteAudience;
  params: Record<string, string>;
  layout: LayoutSpec;
}

export interface SiteField {
  key: string;
  label: string;
  type: string;
  cardinality?: "one" | "many";
  target_bindings?: string[];
  required?: boolean;
  options?: string[];
  /** Help text of the field (optional, additive to C3); shown with the input. */
  description?: string | I18nText;
  /** Client-side rule definitions (C2 mirror); optional hints, the server decides. */
  rules_client?: unknown[];
}

export interface FieldsResponse {
  fields: SiteField[];
}

export interface PaymentIntent {
  intent_id: string | null;
  status: string;
  amount?: unknown;
  paid_at?: string | null;
  expires_at?: string | null;
  provider_ref?: string | null;
  checkout_url?: string | null;
}

export interface SiteRecord {
  capabilities?: {
    update?: boolean;
    delete?: boolean;
    transitions?: string[];
    transition_requires?: Record<string, string[]>;
    payment_fields?: string[];
  };
  id: string;
  values: Record<string, unknown>;
  title?: string | null;
  created_at: string;
  updated_at: string;
}

export interface Paginated<T> {
  items: T[];
  total: number;
  page: number;
  per_page: number;
  total_pages?: number;
}

export interface ListQuery {
  page?: number;
  per_page?: number;
  /** `filter[<field>]=<value>` pairs. */
  mine?: boolean;
  min?: Record<string, string>;
  max?: Record<string, string>;
  filter?: Record<string, string>;
  /** `<field>` or `-<field>`. */
  sort?: string;
}

export interface SubmitResult {
  id: string;
  values: Record<string, unknown>;
}

export interface UpdateResult extends SubmitResult {
  updated_at: string;
}

export interface LoginResult {
  operator: SiteOperator;
}

/** One entry of a `validation_failed` report (C2); both `field` and a JSON-pointer `path` occur. */
export interface FieldIssue {
  field?: string;
  path?: string;
  code: string;
  /** Schema constants of the failed rule (`{bound}` for min/max/length rules). */
  params?: Record<string, unknown>;
  message?: string;
}
