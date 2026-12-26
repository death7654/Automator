// Sample insights for "Preview with sample data".
//
// Not hand-written: this is the real output of the Rust pipeline (insights::compute) run on
// a generated three-week history shaped like the sample sessions in engine.service.ts, with
// the app ids swapped for the "demo-*" ids used there. Scores from generated data say
// nothing about how well the model will do on a real person's history, and the UI says so.
// Regenerate it if the pipeline's output shape changes.

import type { Insights } from "./insights.types";

export const DEMO_INSIGHTS: Insights = {
  "status": "ready",
  "message": "",
  "computed_at": "2026-12-11T10:00:00Z",
  "summary": {
    "sessions_total": 357,
    "sessions_kept": 357,
    "transactions": 53,
    "min_count": 3,
    "frequent_itemsets": 21
  },
  "rules": [
    {
      "antecedent": [
        {
          "app_id": "demo-figma",
          "name": "Figma",
          "category": "Design"
        }
      ],
      "consequent": [
        {
          "app_id": "demo-slack",
          "name": "Slack",
          "category": "Comms"
        },
        {
          "app_id": "demo-zoom",
          "name": "Zoom",
          "category": "Comms"
        }
      ],
      "support": 0.2264,
      "confidence": 1.0,
      "lift": 4.4167,
      "rule_count": 12,
      "antecedent_count": 12
    },
    {
      "antecedent": [
        {
          "app_id": "demo-figma",
          "name": "Figma",
          "category": "Design"
        }
      ],
      "consequent": [
        {
          "app_id": "demo-zoom",
          "name": "Zoom",
          "category": "Comms"
        }
      ],
      "support": 0.2264,
      "confidence": 1.0,
      "lift": 4.4167,
      "rule_count": 12,
      "antecedent_count": 12
    },
    {
      "antecedent": [
        {
          "app_id": "demo-figma",
          "name": "Figma",
          "category": "Design"
        },
        {
          "app_id": "demo-slack",
          "name": "Slack",
          "category": "Comms"
        }
      ],
      "consequent": [
        {
          "app_id": "demo-zoom",
          "name": "Zoom",
          "category": "Comms"
        }
      ],
      "support": 0.2264,
      "confidence": 1.0,
      "lift": 4.4167,
      "rule_count": 12,
      "antecedent_count": 12
    },
    {
      "antecedent": [
        {
          "app_id": "demo-slack",
          "name": "Slack",
          "category": "Comms"
        },
        {
          "app_id": "demo-zoom",
          "name": "Zoom",
          "category": "Comms"
        }
      ],
      "consequent": [
        {
          "app_id": "demo-figma",
          "name": "Figma",
          "category": "Design"
        }
      ],
      "support": 0.2264,
      "confidence": 1.0,
      "lift": 4.4167,
      "rule_count": 12,
      "antecedent_count": 12
    },
    {
      "antecedent": [
        {
          "app_id": "demo-zoom",
          "name": "Zoom",
          "category": "Comms"
        }
      ],
      "consequent": [
        {
          "app_id": "demo-figma",
          "name": "Figma",
          "category": "Design"
        }
      ],
      "support": 0.2264,
      "confidence": 1.0,
      "lift": 4.4167,
      "rule_count": 12,
      "antecedent_count": 12
    },
    {
      "antecedent": [
        {
          "app_id": "demo-zoom",
          "name": "Zoom",
          "category": "Comms"
        }
      ],
      "consequent": [
        {
          "app_id": "demo-figma",
          "name": "Figma",
          "category": "Design"
        },
        {
          "app_id": "demo-slack",
          "name": "Slack",
          "category": "Comms"
        }
      ],
      "support": 0.2264,
      "confidence": 1.0,
      "lift": 4.4167,
      "rule_count": 12,
      "antecedent_count": 12
    },
    {
      "antecedent": [
        {
          "app_id": "demo-code",
          "name": "Visual Studio Code",
          "category": "Engineering"
        }
      ],
      "consequent": [
        {
          "app_id": "demo-term",
          "name": "Windows Terminal",
          "category": "Engineering"
        }
      ],
      "support": 0.2453,
      "confidence": 1.0,
      "lift": 4.0769,
      "rule_count": 13,
      "antecedent_count": 13
    },
    {
      "antecedent": [
        {
          "app_id": "demo-term",
          "name": "Windows Terminal",
          "category": "Engineering"
        }
      ],
      "consequent": [
        {
          "app_id": "demo-code",
          "name": "Visual Studio Code",
          "category": "Engineering"
        }
      ],
      "support": 0.2453,
      "confidence": 1.0,
      "lift": 4.0769,
      "rule_count": 13,
      "antecedent_count": 13
    },
    {
      "antecedent": [
        {
          "app_id": "demo-code",
          "name": "Visual Studio Code",
          "category": "Engineering"
        },
        {
          "app_id": "demo-chrome",
          "name": "Google Chrome",
          "category": "Web"
        }
      ],
      "consequent": [
        {
          "app_id": "demo-term",
          "name": "Windows Terminal",
          "category": "Engineering"
        }
      ],
      "support": 0.2264,
      "confidence": 1.0,
      "lift": 4.0769,
      "rule_count": 12,
      "antecedent_count": 12
    },
    {
      "antecedent": [
        {
          "app_id": "demo-term",
          "name": "Windows Terminal",
          "category": "Engineering"
        },
        {
          "app_id": "demo-chrome",
          "name": "Google Chrome",
          "category": "Web"
        }
      ],
      "consequent": [
        {
          "app_id": "demo-code",
          "name": "Visual Studio Code",
          "category": "Engineering"
        }
      ],
      "support": 0.2264,
      "confidence": 1.0,
      "lift": 4.0769,
      "rule_count": 12,
      "antecedent_count": 12
    },
    {
      "antecedent": [
        {
          "app_id": "demo-code",
          "name": "Visual Studio Code",
          "category": "Engineering"
        }
      ],
      "consequent": [
        {
          "app_id": "demo-term",
          "name": "Windows Terminal",
          "category": "Engineering"
        },
        {
          "app_id": "demo-chrome",
          "name": "Google Chrome",
          "category": "Web"
        }
      ],
      "support": 0.2264,
      "confidence": 0.9231,
      "lift": 4.0769,
      "rule_count": 12,
      "antecedent_count": 13
    },
    {
      "antecedent": [
        {
          "app_id": "demo-term",
          "name": "Windows Terminal",
          "category": "Engineering"
        }
      ],
      "consequent": [
        {
          "app_id": "demo-code",
          "name": "Visual Studio Code",
          "category": "Engineering"
        },
        {
          "app_id": "demo-chrome",
          "name": "Google Chrome",
          "category": "Web"
        }
      ],
      "support": 0.2264,
      "confidence": 0.9231,
      "lift": 4.0769,
      "rule_count": 12,
      "antecedent_count": 13
    },
    {
      "antecedent": [
        {
          "app_id": "demo-chrome",
          "name": "Google Chrome",
          "category": "Web"
        },
        {
          "app_id": "demo-obsidian",
          "name": "Obsidian",
          "category": "Personal"
        }
      ],
      "consequent": [
        {
          "app_id": "demo-spotify",
          "name": "Spotify",
          "category": "Personal"
        }
      ],
      "support": 0.283,
      "confidence": 1.0,
      "lift": 3.5333,
      "rule_count": 15,
      "antecedent_count": 15
    },
    {
      "antecedent": [
        {
          "app_id": "demo-chrome",
          "name": "Google Chrome",
          "category": "Web"
        },
        {
          "app_id": "demo-spotify",
          "name": "Spotify",
          "category": "Personal"
        }
      ],
      "consequent": [
        {
          "app_id": "demo-obsidian",
          "name": "Obsidian",
          "category": "Personal"
        }
      ],
      "support": 0.283,
      "confidence": 1.0,
      "lift": 3.5333,
      "rule_count": 15,
      "antecedent_count": 15
    },
    {
      "antecedent": [
        {
          "app_id": "demo-obsidian",
          "name": "Obsidian",
          "category": "Personal"
        }
      ],
      "consequent": [
        {
          "app_id": "demo-chrome",
          "name": "Google Chrome",
          "category": "Web"
        },
        {
          "app_id": "demo-spotify",
          "name": "Spotify",
          "category": "Personal"
        }
      ],
      "support": 0.283,
      "confidence": 1.0,
      "lift": 3.5333,
      "rule_count": 15,
      "antecedent_count": 15
    },
    {
      "antecedent": [
        {
          "app_id": "demo-obsidian",
          "name": "Obsidian",
          "category": "Personal"
        }
      ],
      "consequent": [
        {
          "app_id": "demo-spotify",
          "name": "Spotify",
          "category": "Personal"
        }
      ],
      "support": 0.283,
      "confidence": 1.0,
      "lift": 3.5333,
      "rule_count": 15,
      "antecedent_count": 15
    },
    {
      "antecedent": [
        {
          "app_id": "demo-spotify",
          "name": "Spotify",
          "category": "Personal"
        }
      ],
      "consequent": [
        {
          "app_id": "demo-chrome",
          "name": "Google Chrome",
          "category": "Web"
        },
        {
          "app_id": "demo-obsidian",
          "name": "Obsidian",
          "category": "Personal"
        }
      ],
      "support": 0.283,
      "confidence": 1.0,
      "lift": 3.5333,
      "rule_count": 15,
      "antecedent_count": 15
    },
    {
      "antecedent": [
        {
          "app_id": "demo-spotify",
          "name": "Spotify",
          "category": "Personal"
        }
      ],
      "consequent": [
        {
          "app_id": "demo-obsidian",
          "name": "Obsidian",
          "category": "Personal"
        }
      ],
      "support": 0.283,
      "confidence": 1.0,
      "lift": 3.5333,
      "rule_count": 15,
      "antecedent_count": 15
    },
    {
      "antecedent": [
        {
          "app_id": "demo-figma",
          "name": "Figma",
          "category": "Design"
        }
      ],
      "consequent": [
        {
          "app_id": "demo-slack",
          "name": "Slack",
          "category": "Comms"
        }
      ],
      "support": 0.2264,
      "confidence": 1.0,
      "lift": 2.12,
      "rule_count": 12,
      "antecedent_count": 12
    },
    {
      "antecedent": [
        {
          "app_id": "demo-figma",
          "name": "Figma",
          "category": "Design"
        },
        {
          "app_id": "demo-zoom",
          "name": "Zoom",
          "category": "Comms"
        }
      ],
      "consequent": [
        {
          "app_id": "demo-slack",
          "name": "Slack",
          "category": "Comms"
        }
      ],
      "support": 0.2264,
      "confidence": 1.0,
      "lift": 2.12,
      "rule_count": 12,
      "antecedent_count": 12
    },
    {
      "antecedent": [
        {
          "app_id": "demo-zoom",
          "name": "Zoom",
          "category": "Comms"
        }
      ],
      "consequent": [
        {
          "app_id": "demo-slack",
          "name": "Slack",
          "category": "Comms"
        }
      ],
      "support": 0.2264,
      "confidence": 1.0,
      "lift": 2.12,
      "rule_count": 12,
      "antecedent_count": 12
    },
    {
      "antecedent": [
        {
          "app_id": "demo-obsidian",
          "name": "Obsidian",
          "category": "Personal"
        }
      ],
      "consequent": [
        {
          "app_id": "demo-chrome",
          "name": "Google Chrome",
          "category": "Web"
        }
      ],
      "support": 0.283,
      "confidence": 1.0,
      "lift": 1.325,
      "rule_count": 15,
      "antecedent_count": 15
    },
    {
      "antecedent": [
        {
          "app_id": "demo-obsidian",
          "name": "Obsidian",
          "category": "Personal"
        },
        {
          "app_id": "demo-spotify",
          "name": "Spotify",
          "category": "Personal"
        }
      ],
      "consequent": [
        {
          "app_id": "demo-chrome",
          "name": "Google Chrome",
          "category": "Web"
        }
      ],
      "support": 0.283,
      "confidence": 1.0,
      "lift": 1.325,
      "rule_count": 15,
      "antecedent_count": 15
    },
    {
      "antecedent": [
        {
          "app_id": "demo-spotify",
          "name": "Spotify",
          "category": "Personal"
        }
      ],
      "consequent": [
        {
          "app_id": "demo-chrome",
          "name": "Google Chrome",
          "category": "Web"
        }
      ],
      "support": 0.283,
      "confidence": 1.0,
      "lift": 1.325,
      "rule_count": 15,
      "antecedent_count": 15
    },
    {
      "antecedent": [
        {
          "app_id": "demo-code",
          "name": "Visual Studio Code",
          "category": "Engineering"
        }
      ],
      "consequent": [
        {
          "app_id": "demo-chrome",
          "name": "Google Chrome",
          "category": "Web"
        }
      ],
      "support": 0.2264,
      "confidence": 0.9231,
      "lift": 1.2231,
      "rule_count": 12,
      "antecedent_count": 13
    },
    {
      "antecedent": [
        {
          "app_id": "demo-code",
          "name": "Visual Studio Code",
          "category": "Engineering"
        },
        {
          "app_id": "demo-term",
          "name": "Windows Terminal",
          "category": "Engineering"
        }
      ],
      "consequent": [
        {
          "app_id": "demo-chrome",
          "name": "Google Chrome",
          "category": "Web"
        }
      ],
      "support": 0.2264,
      "confidence": 0.9231,
      "lift": 1.2231,
      "rule_count": 12,
      "antecedent_count": 13
    },
    {
      "antecedent": [
        {
          "app_id": "demo-term",
          "name": "Windows Terminal",
          "category": "Engineering"
        }
      ],
      "consequent": [
        {
          "app_id": "demo-chrome",
          "name": "Google Chrome",
          "category": "Web"
        }
      ],
      "support": 0.2264,
      "confidence": 0.9231,
      "lift": 1.2231,
      "rule_count": 12,
      "antecedent_count": 13
    }
  ],
  "groups": [
    {
      "apps": [
        {
          "app_id": "demo-figma",
          "name": "Figma",
          "category": "Design"
        },
        {
          "app_id": "demo-slack",
          "name": "Slack",
          "category": "Comms"
        },
        {
          "app_id": "demo-zoom",
          "name": "Zoom",
          "category": "Comms"
        }
      ],
      "confidence": 1.0,
      "lift": 4.4167,
      "count": 12,
      "support": 0.2264
    },
    {
      "apps": [
        {
          "app_id": "demo-code",
          "name": "Visual Studio Code",
          "category": "Engineering"
        },
        {
          "app_id": "demo-term",
          "name": "Windows Terminal",
          "category": "Engineering"
        },
        {
          "app_id": "demo-chrome",
          "name": "Google Chrome",
          "category": "Web"
        }
      ],
      "confidence": 1.0,
      "lift": 4.0769,
      "count": 12,
      "support": 0.2264
    },
    {
      "apps": [
        {
          "app_id": "demo-chrome",
          "name": "Google Chrome",
          "category": "Web"
        },
        {
          "app_id": "demo-obsidian",
          "name": "Obsidian",
          "category": "Personal"
        },
        {
          "app_id": "demo-spotify",
          "name": "Spotify",
          "category": "Personal"
        }
      ],
      "confidence": 1.0,
      "lift": 3.5333,
      "count": 15,
      "support": 0.283
    }
  ],
  "persona": {
    "title": "Early bird, engineering-focused",
    "summary": "You work mostly in the morning with engineering work. You are busiest between 09:00 and 12:00, and your style is deep focus.",
    "chronotype": "Early bird",
    "peak_start_hour": 9,
    "peak_end_hour": 12,
    "dominant_category": "Engineering",
    "category_shares": [
      {
        "category": "Engineering",
        "share": 0.3326,
        "secs": 103501
      },
      {
        "category": "Comms",
        "share": 0.1965,
        "secs": 61137
      },
      {
        "category": "Web",
        "share": 0.1868,
        "secs": 58140
      },
      {
        "category": "Personal",
        "share": 0.1742,
        "secs": 54210
      },
      {
        "category": "Design",
        "share": 0.1099,
        "secs": 34189
      }
    ],
    "focus_style": "Deep focus",
    "avg_session_secs": 872,
    "median_session_secs": 704,
    "switches_per_hour": 4.1301,
    "weekend_share": 0.0479,
    "days_observed": 18,
    "total_secs": 311177,
    "confidence": "high",
    "traits": [
      {
        "label": "Early bird",
        "detail": "Busiest 09:00\u201312:00. 41% of your tracked time is in the morning."
      },
      {
        "label": "Engineering",
        "detail": "33% of your time goes to Engineering apps."
      },
      {
        "label": "Deep focus",
        "detail": "About 4 focus changes per hour; the typical stretch in one app is 11m 44s."
      },
      {
        "label": "Weekends",
        "detail": "5% of your tracked time falls on weekends."
      }
    ]
  },
  "evaluation": {
    "status": "ready",
    "message": "",
    "k": 3,
    "n_train_transactions": 37,
    "n_test_transactions": 16,
    "n_cases": 43,
    "n_skipped_unseen": 0,
    "models": [
      {
        "name": "Most popular apps",
        "hit_at_1": 0.3721,
        "hit_at_k": 0.6279,
        "mrr": 0.5725,
        "answered_share": 1.0
      },
      {
        "name": "Time of day only",
        "hit_at_1": 1.0,
        "hit_at_k": 1.0,
        "mrr": 1.0,
        "answered_share": 1.0
      },
      {
        "name": "Mined rules only",
        "hit_at_1": 0.814,
        "hit_at_k": 0.814,
        "mrr": 0.814,
        "answered_share": 0.907
      },
      {
        "name": "Rules + time + popularity",
        "hit_at_1": 0.9767,
        "hit_at_k": 1.0,
        "mrr": 0.9884,
        "answered_share": 1.0
      }
    ],
    "rule_check": {
      "rules_checked": 30,
      "avg_train_confidence": 0.95,
      "avg_heldout_confidence": 0.9095
    },
    "weights": {
      "rules": 0.25,
      "time": 0.5,
      "popularity": 0.25
    },
    "weights_tuned": true
  },
  "weights": {
    "rules": 0.25,
    "time": 0.75,
    "popularity": 0.0
  },
  "weights_tuned": true
};
