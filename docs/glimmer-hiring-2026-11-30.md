# Glimmer hiring

Revision: 2026-11-30. Owner decision.

## First come, first served

We take cover letters only. No resumes and no application forms. We read every cover letter that comes in, in the order it arrives, and interview in that order. When a role opens, the first applicant who meets the role's stated requirements and passes the interview gets the job. We don't rank candidates against each other or hold out for a "best" one. This matches Glimmer's belief in no competition.

- Each role lists its requirements up front: for example a required trade license, a background check for work in people's homes, or the hours and location.
- Every cover letter is timestamped when it arrives, and a person reads every one, in that order.
- The form asks for a name and an email, and the cover letter. Nothing else: no resume, phone number, address, work history or other questions.
- We interview applicants who meet the requirements, in the order they applied. The interview checks that the person can do the job and fits how we work. It isn't a contest against other candidates.
- The first applicant who passes the interview is offered the role. If they decline or don't pass, we move to the next applicant in line.
- The order, the requirements and the interview are the same for everyone.
- Jobs are posted only on our own websites. Everyone applies at projectatom.ai/jobs (linked from the Pay and pricing page on every site), which shows a public count of letters received. Letters are stored in D1 (PETITIONS_DB, table job_letters, timestamped for first come, first served) and emailed to projectatomai@gmail.com. Openings aren't shared on job boards or anywhere else.

## Jobs page and form: agent friendly, bot filtered

- Crawlable and easy to use: jobs and the hiring process are plain, semantic HTML pages, listed in each site's sitemap and llms.txt, allowed in robots.txt, with JobPosting structured data. People and their AI agents can read them and follow them without special tools.
- No MCP servers on the websites for this.
- Bot filtering uses Cloudflare only: Cloudflare's bot protection on the sites, and Cloudflare Turnstile on the letter form. Verified search and AI crawlers can read the pages; spam bots can't submit the form.
- Nothing else gets in the way: no extra CAPTCHAs, account sign-ups or questions.

## Mistakes: we correct, we don't count strikes

There are no strikes and no set number of mistakes before someone has to leave. When something goes wrong, we work with the person to correct the behavior.

- Talk about it soon after it happens: what went wrong, why it matters, and what to do differently.
- Agree on the fix together, with coaching, training or a change in how the work is set up, and check in until it sticks.
- Keep a short written note of the issue and the plan, so both sides remember what was agreed.
- Mistakes are how people learn. The goal is a better coworker, not a record against them.

Open question for the owner: conduct that puts people at risk, such as violence, threats, theft, fraud or harassment, may still need immediate action to protect customers and coworkers.

## To validate

- Legal review of first-come hiring in each state and country we hire in, including anti-discrimination and disability accommodation.
- Who keeps the correction notes and how a person can see and respond to them.
