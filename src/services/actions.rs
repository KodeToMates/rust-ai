use crate::models::ActionLink;

pub fn determine_action_links(query: &str, reply: &str) -> Vec<ActionLink> {
    pick_action_links(query)
        .or_else(|| pick_action_links(reply))
        .unwrap_or_else(|| {
            vec![
                link("Explore Services", "/what-we-do"),
                link("Get in Touch", "/contact"),
            ]
        })
}

fn pick_action_links(text: &str) -> Option<Vec<ActionLink>> {
    let s = text.to_lowercase();

    if contains_any(&s, &["invitation", "rsvp", "wedding", "gala", "event invite"]) {
        return Some(vec![
            link("Explore Digital Invitations", "/what-we-do/digital-invitation"),
            link("Start Your Enquiry", "/contact"),
        ]);
    }

    if contains_any(
        &s,
        &["redesign", "moderniz", "revamp", "outdated", "dated", "rebuild", "migrat"],
    ) {
        return Some(vec![
            link("Website Redesign Scope", "/what-we-do/website-redesign"),
            link("Request Redesign Audit", "/contact"),
        ]);
    }

    if contains_any(
        &s,
        &[
            "seo",
            "crawl",
            "search engine",
            "rank",
            "core web vital",
            "sitemap",
            "schema",
        ],
    ) {
        return Some(vec![
            link("Explore Technical SEO", "/what-we-do/seo"),
            link("Request Free SEO Audit", "/contact"),
        ]);
    }

    if contains_any(
        &s,
        &[
            "quote",
            "price",
            "pricing",
            "cost",
            "how much",
            "charge",
            "fee",
            "rate",
            "budget",
            "hire",
            "contact",
            "email",
        ],
    ) {
        return Some(vec![
            link("Start Your Enquiry", "/contact"),
            link("Explore Services", "/what-we-do"),
        ]);
    }

    if contains_any(
        &s,
        &[
            "web dev",
            "website dev",
            "next.js",
            "nextjs",
            "react",
            "tech stack",
            "stack",
            "typescript",
            "tailwind",
            "build a website",
            "new website",
        ],
    ) {
        return Some(vec![
            link("Explore Website Dev", "/what-we-do/website-dev"),
            link("View Projects", "/projects"),
        ]);
    }

    if contains_any(&s, &["project", "portfolio", "case study"]) {
        return Some(vec![
            link("View Projects", "/projects"),
            link("Start a Project", "/contact"),
        ]);
    }

    if contains_any(&s, &["community", "join", "collaborat"]) {
        return Some(vec![
            link("Explore Community", "/community"),
            link("Join KodeToMates", "/join"),
        ]);
    }

    if contains_any(&s, &["blog", "article", "resource"]) {
        return Some(vec![
            link("Read the Blog", "/blog"),
            link("Explore Resources", "/resources"),
        ]);
    }

    if contains_any(&s, &["about", "who are you", "team"]) {
        return Some(vec![
            link("About KodeToMates", "/about"),
            link("Get in Touch", "/contact"),
        ]);
    }

    if contains_any(&s, &["faq", "timeline", "how long"]) {
        return Some(vec![
            link("Browse FAQ", "/faq"),
            link("Get in Touch", "/contact"),
        ]);
    }

    None
}

fn contains_any(haystack: &str, needles: &[&str]) -> bool {
    needles.iter().any(|n| haystack.contains(n))
}

fn link(label: &str, href: &str) -> ActionLink {
    ActionLink {
        label: label.to_string(),
        href: href.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prefers_query_intent_over_reply_mentions() {
        let links = determine_action_links(
            "Tell me about wedding invitations",
            "We also do great SEO work.",
        );
        assert_eq!(links[0].href, "/what-we-do/digital-invitation");
    }

    #[test]
    fn routes_pricing_questions_to_contact() {
        let links = determine_action_links("how much ktm charge?", "Custom-scoped pricing.");
        assert_eq!(links[0].href, "/contact");
        let links2 = determine_action_links(
            "how much ktm charge for website dev ?",
            "Custom-scoped pricing.",
        );
        assert_eq!(links2[0].href, "/contact");
    }

    #[test]
    fn falls_back_to_default_links() {
        let links = determine_action_links("hello", "Vanakkam!");
        assert_eq!(links.len(), 2);
        assert_eq!(links[0].href, "/what-we-do");
        assert_eq!(links[1].href, "/contact");
    }
}
