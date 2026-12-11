// Shapes returned by the Rust commands get_insights and recommend_apps (see insights.rs).
// Field names are snake_case on purpose: they are passed through from Rust unchanged.

export interface AppView {
  app_id: string;
  name: string;
  category: string;
}

/** Association rule: when the apps on the left are in use, the apps on the right usually are too. */
export interface RuleView {
  antecedent: AppView[];
  consequent: AppView[];
  support: number;
  confidence: number;
  lift: number;
  rule_count: number;
  antecedent_count: number;
}

/** A set of apps used together, suggested as a workspace. */
export interface GroupView {
  apps: AppView[];
  confidence: number;
  lift: number;
  count: number;
  support: number;
}

export interface CategoryShare {
  category: string;
  share: number;
  secs: number;
}
export interface PersonaTrait {
  label: string;
  detail: string;
}
export interface Persona {
  title: string;
  summary: string;
  chronotype: string;
  peak_start_hour: number;
  peak_end_hour: number;
  dominant_category: string;
  category_shares: CategoryShare[];
  focus_style: string;
  avg_session_secs: number;
  median_session_secs: number;
  switches_per_hour: number;
  weekend_share: number;
  days_observed: number;
  total_secs: number;
  confidence: "low" | "medium" | "high";
  traits: PersonaTrait[];
}

export interface ModelScore {
  name: string;
  hit_at_1: number;
  hit_at_k: number;
  mrr: number;
  answered_share: number;
}
export interface RuleCheck {
  rules_checked: number;
  avg_train_confidence: number;
  avg_heldout_confidence: number;
}
export interface Weights {
  rules: number;
  time: number;
  popularity: number;
}
export interface EvaluationReport {
  status: "ready" | "not_enough_data";
  message: string;
  k: number;
  n_train_transactions: number;
  n_test_transactions: number;
  n_cases: number;
  n_skipped_unseen: number;
  models: ModelScore[];
  rule_check: RuleCheck | null;
  weights: Weights;
  weights_tuned: boolean;
}

export interface DataSummary {
  sessions_total: number;
  sessions_kept: number;
  transactions: number;
  min_count: number;
  frequent_itemsets: number;
}

export interface Insights {
  status: "computing" | "no_data" | "learning" | "ready";
  message: string;
  computed_at: string | null;
  summary: DataSummary;
  rules: RuleView[];
  groups: GroupView[];
  persona: Persona | null;
  evaluation: EvaluationReport;
  weights: Weights;
  weights_tuned: boolean;
}

export interface RecommendationView {
  app: AppView;
  score: number;
  reasons: string[];
}
export interface Recommendations {
  ready: boolean;
  hour: number;
  context: AppView[];
  items: RecommendationView[];
}
