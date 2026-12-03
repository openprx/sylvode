import type { I18nText, ManifestBinding } from "./site/types";

export type Locale = "en" | "zh";

/** Updates `<html lang="...">` in the browser to match the active locale. */
export function syncDocumentLang(locale: Locale): void {
  try {
    if (typeof document !== "undefined" && document.documentElement) {
      document.documentElement.lang = locale;
    }
  } catch {
    // non-browser environment
  }
}

/** `?lang=zh|en` wins, then the browser language; the site content itself carries i18n maps. */
export function detectLocale(): Locale {
  let detected: Locale = "en";
  try {
    const param = new URLSearchParams(window.location.search).get("lang");
    if (param === "zh" || param === "en") {
      detected = param;
      syncDocumentLang(detected);
      return detected;
    }
  } catch {
    // no window.location (never in the browser)
  }
  try {
    for (const tag of navigator.languages?.length ? navigator.languages : [navigator.language]) {
      const language = tag?.toLowerCase().split("-")[0];
      if (language === "zh" || language === "en") {
        detected = language;
        break;
      }
    }
  } catch {
    // no navigator
  }
  syncDocumentLang(detected);
  return detected;
}

const MESSAGES = {
  en: {
    "record.create": "New record",
    "record.title": "Record",
    "record.open": "Open",
    "record.cards": "Cards",
    "record.table": "Table",
    "record.filter": "Apply filters",
    "record.min": "{field} · minimum",
    "record.max": "{field} · maximum",
    "record.delete": "Delete record",
    "record.pay": "Pay",
    "record.paymentTitle": "Payment",
    "record.paymentStatus": "Status",
    "record.paymentAmount": "Amount",
    "record.paymentExpires": "Expires in {time}",
    "record.paymentExpired": "Payment window expired",
    "record.paymentCheckout": "Open checkout",
    "record.confirmMockPayment": "Confirm test payment",
    "record.failMockPayment": "Simulate failure",
    "record.confirmTransition": "Are you sure you want to {action}?",
    "record.transitionNeedsFields": "Complete the required fields to {action}:",
    "account.register": "Create account",
    "account.signInAfterRegistration": "Sign in to continue with your account.",
    "account.login": "Visitor sign in",
    "account.signedIn": "Signed in",
    "account.switchToRegister": "Need an account? Create one",
    "account.switchToLogin": "Already have an account? Sign in",
    "account.operatorLink": "Operator sign in",
    "account.visitorLink": "Back to visitor sign in",
    "app.loading": "Loading...",
    "app.noSite":
      "No site is configured. Set VITE_SV_SITE_SLUG or open the page with ?site=<slug>.",
    "app.error": "The site could not be loaded.",
    "app.retry": "Retry",
    "app.notFound": "Page not found",
    "app.home": "Back to the home page",
    "app.mock": "Mock data",
    "nav.mine": "My requests",
    "nav.login": "Sign in",
    "nav.logout": "Sign out",
    "nav.operator": "Records",
    "nav.menu": "Menu",
    "nav.browse": "Browse",
    "page.operatorRequired": "This page is for site operators.",
    "page.signIn": "Sign in",
    "page.notSetUp": "This page is not set up yet",
    "page.notSetUpBody": "An administrator has not connected this page to a form yet.",
    "layout.unknownNode": "Unsupported component: {type}",
    "layout.nodeError": "This block could not be shown.",
    "layout.sourceError": "Some data could not be loaded.",
    "layout.queryNotAllowed":
      "This list uses a filter or sort that is not available on this page. Contact the site owner to update it.",
    "layout.noRows": "No rows",
    "layout.expand": "Expand",
    "layout.collapse": "Collapse",
    "layout.submit": "Submit",
    "layout.confirm": "Confirm",
    "layout.cancel": "Cancel",
    "layout.actionFailed": "The action failed.",
    "layout.notAvailable": "Not available on this site.",
    "form.required": "This field is required.",
    "form.requiredNote": "Fields marked * are required.",
    "form.fixFields": "Check the highlighted fields and try again.",
    "form.sending": "Sending...",
    "form.sentTitle": "Your request was sent",
    "form.sentBody": "This is what we received.",
    "form.sendAnother": "Send another",
    "form.viewMine": "View my requests",
    "form.noneOption": "Not selected",
    "rule.min": "Must be at least {bound}.",
    "rule.max": "Must be at most {bound}.",
    "rule.min_length": "Use at least {bound} characters.",
    "rule.max_length": "Use at most {bound} characters.",
    "rule.min_count": "Choose at least {bound}.",
    "rule.max_count": "Choose at most {bound}.",
    "rule.pattern": "Use the requested format.",
    "rule.enum": "Choose one of the listed values.",
    "rule.email": "Enter a valid email address.",
    "rule.url": "Enter a valid web address starting with http:// or https://.",
    "rule.invalid": "This value is not accepted.",
    "hint.min": "Minimum {bound}.",
    "hint.max": "Maximum {bound}.",
    "hint.min_length": "At least {bound} characters.",
    "hint.max_length": "Up to {bound} characters.",
    "hint.min_count": "Choose at least {bound}.",
    "hint.max_count": "Choose at most {bound}.",
    "err.conflict": "The record changed meanwhile. Reload and try again.",
    "err.rateLimited": "Too many requests. Try again in a moment.",
    "err.rateLimitedIn": "Too many requests. Try again in {seconds} s.",
    "err.rateLimitedDone": "You can try again now.",
    "err.signIn": "Your session has ended. Sign in again.",
    "err.forbidden": "You are not allowed to do this.",
    "err.originRefused":
      "This address cannot submit changes. Open the site from its primary URL and try again.",
    "err.notFound": "This record could not be found.",
    "err.tooLarge": "Too much data was sent. Shorten the text and try again.",
    "err.server": "Something went wrong on our side. Try again in a moment.",
    "err.network": "The request did not reach the server. Check your connection and try again.",
    "err.validation": "Some values were not accepted. Check the highlighted fields.",
    "err.constraint": "This change is not allowed by the rules of this list.",
    "err.filter": "The list cannot be filtered by that field.",
    "err.generic": "The request failed. Try again, and tell the site owner if it keeps failing.",
    "err.details": "Details",
    "form.submitted": "Submitted",
    "form.saved": "Saved",
    "form.fieldNotAllowed": "This field is not allowed.",
    "mine.title": "My records",
    "mine.empty": "You have not submitted anything yet.",
    "mine.none": "This site does not list your records.",
    "login.title": "Operator sign in",
    "login.email": "Email",
    "login.password": "Password",
    "login.submit": "Sign in",
    "login.failed": "Sign-in failed. Try again in a moment.",
    "account.invalid":
      "Registration failed. Check your email and use a password of 8 to 72 bytes, or sign in to an existing account.",
    "login.badCredentials": "Email or password is incorrect.",
    "login.signingIn": "Signing in...",
    "op.title": "Records",
    "op.edit": "Edit",
    "op.save": "Save",
    "op.saving": "Saving...",
    "op.actions": "Actions",
    "op.editRecord": "Edit {name}",
    "op.close": "Close",
    "op.filter": "Filter",
    "op.all": "All",
    "op.sort": "Sort",
    "op.prev": "Previous",
    "op.next": "Next",
    "op.page": "Page {page} of {pages}",
    "op.empty": "No records",
    "op.readOnly": "No fields can be updated on this binding.",
    "op.noAccess": "You have no access to this list.",
    "common.created": "Created",
    "common.updated": "Updated",
    "common.close": "Close",
    "common.dismiss": "Dismiss",
    "common.yes": "Yes",
    "common.no": "No",
    "theme.system": "System",
    "theme.light": "Light",
    "theme.dark": "Dark",
    "theme.cycle": "Theme: {mode}. Switch to {next}.",
    "list.failed": "The list could not be loaded.",
    "md.newTab": "(opens in a new tab)",
    "footer.poweredBy": "Powered by Sylvode",
    "record.count": "{count} records",
    "record.gallery": "Images",
    "record.details": "Details",
    "record.backToList": "Back to {name}",
    "login.visitorTab": "Sign in",
    "login.registerTab": "Create account",
    "login.operatorBadge": "Operator access",
    "login.subtitle": "Sign in to view your orders and requests.",
    "login.registerSubtitle": "Create a visitor account to track your orders and requests.",
    "login.operatorSubtitle": "Sign in with your workspace operator credentials.",
    "grid.search": "Search items...",
    "grid.all": "All",
    "grid.sortDefault": "Featured",
    "grid.sortAsc": "Price: low to high",
    "grid.sortDesc": "Price: high to low",
    "grid.showing": "{count} items",
    "grid.noMatches": "No items match your filters.",
    "grid.reset": "Reset filters",
    "grid.view": "View details",
    "record.quickAdd": "Add to cart",
    "record.quickSubmit": "Add {name}",
    "record.quickAdded": "Added to cart",
    "record.quickSubmitted": "Submitted",
    "record.goToCart": "Go to cart",
    "record.goToCheckout": "Checkout",
    "record.signInToOrder": "Sign in or create an account to continue.",
    "record.viewCreated": "Open record",
    "record.qty": "Quantity",
    "record.outOfStock": "Out of stock",
  },
  zh: {
    "record.create": "新建记录",
    "record.title": "记录",
    "record.open": "查看",
    "record.cards": "卡片",
    "record.table": "表格",
    "record.filter": "应用筛选",
    "record.min": "{field} · 最小值",
    "record.max": "{field} · 最大值",
    "record.delete": "删除记录",
    "record.pay": "支付",
    "record.paymentTitle": "支付信息",
    "record.paymentStatus": "状态",
    "record.paymentAmount": "金额",
    "record.paymentExpires": "剩余支付时间 {time}",
    "record.paymentExpired": "支付已超时",
    "record.paymentCheckout": "前往支付页面",
    "record.confirmMockPayment": "确认测试支付",
    "record.failMockPayment": "模拟支付失败",
    "record.confirmTransition": "确定要执行「{action}」吗？",
    "record.transitionNeedsFields": "请填写以下必填项以执行「{action}」：",
    "account.register": "注册账户",
    "account.signInAfterRegistration": "请登录以继续使用账户。",
    "account.login": "访客登录",
    "account.signedIn": "已登录",
    "account.switchToRegister": "还没有账户？去注册",
    "account.switchToLogin": "已有账户？去登录",
    "account.operatorLink": "运营人员登录",
    "account.visitorLink": "返回访客登录",
    "app.loading": "加载中...",
    "app.noSite": "未配置站点。请设置 VITE_SV_SITE_SLUG，或使用 ?site=<slug> 打开页面。",
    "app.error": "站点加载失败。",
    "app.retry": "重试",
    "app.notFound": "页面不存在",
    "app.home": "返回首页",
    "app.mock": "模拟数据",
    "nav.mine": "我的提交",
    "nav.login": "登录",
    "nav.logout": "退出登录",
    "nav.operator": "记录",
    "nav.menu": "菜单",
    "nav.browse": "浏览",
    "page.operatorRequired": "此页面仅限站点运营人员。",
    "page.signIn": "登录",
    "page.notSetUp": "此页面尚未设置好",
    "page.notSetUpBody": "管理员尚未把此页面连接到表单。",
    "layout.unknownNode": "不支持的组件：{type}",
    "layout.nodeError": "此区块无法显示。",
    "layout.sourceError": "部分数据无法加载。",
    "layout.queryNotAllowed": "此列表使用了本页不支持的筛选或排序，请联系站点管理员更新。",
    "layout.noRows": "暂无数据",
    "layout.expand": "展开",
    "layout.collapse": "收起",
    "layout.submit": "提交",
    "layout.confirm": "确认",
    "layout.cancel": "取消",
    "layout.actionFailed": "操作失败。",
    "layout.notAvailable": "此站点不支持。",
    "form.required": "此项为必填。",
    "form.requiredNote": "标 * 的字段为必填。",
    "form.fixFields": "请检查标出的字段后重试。",
    "form.sending": "正在提交...",
    "form.sentTitle": "已提交你的请求",
    "form.sentBody": "以下是我们收到的内容。",
    "form.sendAnother": "再提交一条",
    "form.viewMine": "查看我的提交",
    "form.noneOption": "未选择",
    "rule.min": "不能小于 {bound}。",
    "rule.max": "不能大于 {bound}。",
    "rule.min_length": "至少需要 {bound} 个字符。",
    "rule.max_length": "最多 {bound} 个字符。",
    "rule.min_count": "至少选择 {bound} 项。",
    "rule.max_count": "最多选择 {bound} 项。",
    "rule.pattern": "请按要求的格式填写。",
    "rule.enum": "请选择列表中的值。",
    "rule.email": "请输入有效的邮箱地址。",
    "rule.url": "请输入以 http:// 或 https:// 开头的有效网址。",
    "rule.invalid": "此值不被接受。",
    "hint.min": "最小值 {bound}。",
    "hint.max": "最大值 {bound}。",
    "hint.min_length": "至少 {bound} 个字符。",
    "hint.max_length": "最多 {bound} 个字符。",
    "hint.min_count": "至少选择 {bound} 项。",
    "hint.max_count": "最多选择 {bound} 项。",
    "err.conflict": "记录已被修改，请刷新后重试。",
    "err.rateLimited": "请求过多，请稍后再试。",
    "err.rateLimitedIn": "请求过多，请 {seconds} 秒后再试。",
    "err.rateLimitedDone": "现在可以重试了。",
    "err.signIn": "登录已失效，请重新登录。",
    "err.forbidden": "你没有执行此操作的权限。",
    "err.originRefused": "当前访问域名或端口不允许提交写操作，请从站点主入口访问后重试。",
    "err.notFound": "找不到这条记录。",
    "err.tooLarge": "提交的内容过多，请缩短文字后重试。",
    "err.server": "服务器出了问题，请稍后再试。",
    "err.network": "请求没有到达服务器，请检查网络后重试。",
    "err.validation": "部分内容未被接受，请检查标出的字段。",
    "err.constraint": "此列表的规则不允许这项更改。",
    "err.filter": "此列表不能按该字段筛选。",
    "err.generic": "请求失败，请重试；如果持续失败，请联系站点管理员。",
    "err.details": "详情",
    "form.submitted": "已提交",
    "form.saved": "已保存",
    "form.fieldNotAllowed": "不允许填写此字段。",
    "mine.title": "我的提交",
    "mine.empty": "你还没有提交过内容。",
    "mine.none": "此站点不展示你的记录。",
    "login.title": "运营登录",
    "login.email": "邮箱",
    "login.password": "密码",
    "login.submit": "登录",
    "login.failed": "登录失败，请稍后重试。",
    "account.invalid": "注册失败。请检查邮箱并使用 8 至 72 字节的密码，或登录已有账户。",
    "login.badCredentials": "邮箱或密码不正确。",
    "login.signingIn": "正在登录...",
    "op.title": "记录",
    "op.edit": "编辑",
    "op.save": "保存",
    "op.saving": "正在保存...",
    "op.actions": "操作",
    "op.editRecord": "编辑 {name}",
    "op.close": "关闭",
    "op.filter": "筛选",
    "op.all": "全部",
    "op.sort": "排序",
    "op.prev": "上一页",
    "op.next": "下一页",
    "op.page": "第 {page} / {pages} 页",
    "op.empty": "暂无记录",
    "op.readOnly": "此绑定没有可更新的字段。",
    "op.noAccess": "你无权访问此列表。",
    "common.created": "创建时间",
    "common.updated": "更新时间",
    "common.close": "关闭",
    "common.dismiss": "关闭通知",
    "common.yes": "是",
    "common.no": "否",
    "theme.system": "跟随系统",
    "theme.light": "浅色",
    "theme.dark": "深色",
    "theme.cycle": "主题：{mode}。切换为{next}。",
    "list.failed": "列表加载失败。",
    "md.newTab": "（在新标签页打开）",
    "footer.poweredBy": "由 Sylvode 驱动",
    "record.count": "共 {count} 条记录",
    "record.gallery": "图片预览",
    "record.details": "详细信息",
    "record.backToList": "返回{name}",
    "login.visitorTab": "访客登录",
    "login.registerTab": "注册账户",
    "login.operatorBadge": "运营人员通道",
    "login.subtitle": "登录以查看你的订单与提交记录。",
    "login.registerSubtitle": "创建访客账户以跟踪你的订单与请求。",
    "login.operatorSubtitle": "使用工作区运营人员凭据登录。",
    "grid.search": "搜索商品名称或分类…",
    "grid.all": "全部",
    "grid.sortDefault": "默认排序",
    "grid.sortAsc": "价格从低到高",
    "grid.sortDesc": "价格从高到低",
    "grid.showing": "共 {count} 件",
    "grid.noMatches": "没有找到符合条件的商品。",
    "grid.reset": "重置筛选",
    "grid.view": "查看详情",
    "record.quickAdd": "加入购物车",
    "record.quickSubmit": "添加{name}",
    "record.quickAdded": "已加入购物车",
    "record.quickSubmitted": "已提交",
    "record.goToCart": "前往购物车",
    "record.goToCheckout": "直接去结算",
    "record.signInToOrder": "请先登录或注册访客账号后再下单。",
    "record.viewCreated": "查看详情",
    "record.qty": "数量",
    "record.outOfStock": "暂时缺货",
  },
} as const;

export type MessageKey = keyof (typeof MESSAGES)["en"];

export function translate(
  locale: Locale,
  key: MessageKey,
  values: Record<string, string | number> = {},
): string {
  const template: string = MESSAGES[locale][key] ?? MESSAGES.en[key];
  return template.replace(/\{(\w+)\}/g, (_all, name: string) => String(values[name] ?? ""));
}

/** An i18n map or plain text of the site content, in the given locale. */
export function pickText(value: string | I18nText | null | undefined, locale: string): string {
  if (!value) return "";
  if (typeof value === "string") return value;
  return value[locale] || value.en || Object.values(value).find(Boolean) || "";
}

/** Converts a snake_case or kebab-case identifier to readable Title Case. */
export function humanizeKey(key: string): string {
  return key
    .replace(/[_-]+/g, " ")
    .trim()
    .replace(/\b[a-z]/g, (ch) => ch.toUpperCase());
}

const KNOWN_BINDINGS: Record<Locale, Record<string, string>> = {
  en: {
    products: "Products",
    product: "Product",
    orders: "Orders",
    order: "Order",
    order_items: "Order items",
    cart: "Cart",
    carts: "Carts",
    cart_items: "Cart items",
    categories: "Categories",
    category: "Category",
    customers: "Customers",
    reviews: "Reviews",
    tickets: "Tickets",
    requests: "Requests",
    invoices: "Invoices",
    shipments: "Shipments",
    variant: "Variants",
    variants: "Variants",
    order_line: "Order lines",
    shipment_event: "Shipment events",
  },
  zh: {
    products: "商品",
    product: "商品",
    orders: "订单",
    order: "订单",
    order_items: "订单明细",
    cart: "购物车",
    carts: "购物车",
    cart_items: "购物车商品",
    categories: "分类",
    variant: "规格",
    variants: "规格",
    order_line: "订单明细",
    shipment_event: "物流动态",
    category: "分类",
    customers: "客户",
    reviews: "评价",
    tickets: "工单",
    requests: "请求",
    invoices: "发票",
    shipments: "物流",
  },
};

/** Localized label for a manifest binding (prefers manifest title, then known map, then humanized key). */
export function bindingLabel(
  binding: ManifestBinding | undefined,
  fallbackKey: string,
  locale: Locale,
): string {
  const fromManifest = pickText(binding?.title, locale);
  if (fromManifest) return fromManifest;
  const key = binding?.key ?? fallbackKey;
  return KNOWN_BINDINGS[locale][key] ?? KNOWN_BINDINGS.en[key] ?? humanizeKey(key);
}

const KNOWN_TRANSITIONS: Record<Locale, Record<string, string>> = {
  en: {
    ship: "Ship",
    cancel: "Cancel",
    refund: "Refund",
    confirm: "Confirm",
    complete: "Complete",
    deliver: "Deliver",
    approve: "Approve",
    reject: "Reject",
    pack: "Pack",
    pay: "Pay",
    reopen: "Reopen",
    close: "Close",
    archive: "Archive",
    submit: "Submit",
    receive: "Confirm receipt",
  },
  zh: {
    ship: "发货",
    cancel: "取消",
    refund: "退款",
    confirm: "确认",
    complete: "完成",
    deliver: "送达",
    approve: "批准",
    reject: "拒绝",
    pack: "打包",
    pay: "支付",
    reopen: "重新打开",
    close: "关闭",
    archive: "归档",
    submit: "提交",
    receive: "确认收货",
  },
};

/** Localized label for a workflow transition key (never raw snake_case). */
export function transitionLabel(key: string, locale: Locale): string {
  return KNOWN_TRANSITIONS[locale][key] ?? KNOWN_TRANSITIONS.en[key] ?? humanizeKey(key);
}

const PAYMENT_STATUSES: Record<Locale, Record<string, string>> = {
  en: {
    none: "Unpaid",
    pending: "Pending payment",
    succeeded: "Paid",
    failed: "Failed",
    expired: "Expired",
    refunded: "Refunded",
  },
  zh: {
    none: "未支付",
    pending: "待支付",
    succeeded: "已支付",
    failed: "支付失败",
    expired: "已超时",
    refunded: "已退款",
  },
};

/** Localized label for a payment status value. */
export function paymentStatusLabel(status: string, locale: Locale): string {
  return PAYMENT_STATUSES[locale][status] ?? PAYMENT_STATUSES.en[status] ?? humanizeKey(status);
}

export type SemanticTone = "neutral" | "info" | "success" | "warning" | "danger";

const STATUS_TONES: Record<string, SemanticTone> = {
  pending: "warning",
  unpaid: "warning",
  awaiting_payment: "warning",
  draft: "neutral",
  open: "info",
  processing: "info",
  packed: "info",
  preparing: "info",
  paid: "success",
  succeeded: "success",
  confirmed: "success",
  completed: "success",
  delivered: "success",
  active: "success",
  approved: "success",
  published: "success",
  in_stock: "success",
  shipped: "info",
  in_transit: "info",
  dispatched: "info",
  cancelled: "danger",
  canceled: "danger",
  failed: "danger",
  expired: "danger",
  rejected: "danger",
  void: "danger",
  out_of_stock: "danger",
  refunded: "neutral",
  archived: "neutral",
  closed: "neutral",
  none: "neutral",
};

const STATUS_LABELS: Record<Locale, Record<string, string>> = {
  en: {
    pending: "Pending",
    unpaid: "Unpaid",
    awaiting_payment: "Awaiting payment",
    draft: "Draft",
    open: "Open",
    processing: "Processing",
    packed: "Packed",
    preparing: "Preparing",
    paid: "Paid",
    succeeded: "Paid",
    confirmed: "Confirmed",
    completed: "Completed",
    delivered: "Delivered",
    active: "Active",
    approved: "Approved",
    published: "Published",
    in_stock: "In stock",
    shipped: "Shipped",
    in_transit: "In transit",
    dispatched: "Dispatched",
    cancelled: "Cancelled",
    canceled: "Cancelled",
    failed: "Failed",
    expired: "Expired",
    rejected: "Rejected",
    void: "Void",
    out_of_stock: "Out of stock",
    refunded: "Refunded",
    archived: "Archived",
    closed: "Closed",
    none: "None",
  },
  zh: {
    pending: "待处理",
    unpaid: "未支付",
    awaiting_payment: "待支付",
    draft: "草稿",
    open: "进行中",
    processing: "处理中",
    packed: "已打包",
    preparing: "备货中",
    paid: "已支付",
    succeeded: "已支付",
    confirmed: "已确认",
    completed: "已完成",
    delivered: "已送达",
    active: "启用",
    approved: "已批准",
    published: "已发布",
    in_stock: "有货",
    shipped: "已发货",
    in_transit: "运输中",
    dispatched: "已发出",
    cancelled: "已取消",
    canceled: "已取消",
    failed: "失败",
    expired: "已超时",
    rejected: "已拒绝",
    void: "已作废",
    out_of_stock: "缺货",
    refunded: "已退款",
    archived: "已归档",
    closed: "已关闭",
    none: "无",
  },
};

/** Semantic badge tone for a known status/workflow value, or `null` if not a recognized status. */
export function statusBadgeTone(value: string): SemanticTone | null {
  const normalized = value
    .trim()
    .toLowerCase()
    .replace(/[\s-]+/g, "_");
  return STATUS_TONES[normalized] ?? null;
}

/** Localized display label for a status value (falls back to humanized text). */
export function statusLabel(value: string, locale: Locale): string {
  const normalized = value
    .trim()
    .toLowerCase()
    .replace(/[\s-]+/g, "_");
  return STATUS_LABELS[locale][normalized] ?? STATUS_LABELS.en[normalized] ?? humanizeKey(value);
}
