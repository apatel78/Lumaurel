# Put Lumaurel online

This runs the app on AWS Lambda with a Postgres database at Neon, and syncs your banks every day.

- [Before you start](#before-you-start)
- [Deploy](#deploy)
- [Later on](#later-on)
- [Backups](#backups)
- [Do it by hand](#do-it-by-hand)

## Before you start

1. **An AWS account.** [Create one](https://aws.amazon.com/free/). It asks for a card.
2. **A database.** Sign up at [Neon](https://neon.com) (the free plan is enough) and create a project. Pick a region near you.
3. **Tools:** [Git](https://git-scm.com/downloads), [Docker](https://docs.docker.com/get-docker/) (open and running),
   the [AWS CLI v2](https://docs.aws.amazon.com/cli/latest/userguide/getting-started-install.html),
   [jq](https://jqlang.org/download/) and OpenSSL. On a Mac: `brew install awscli jq`.
   On Windows, use [WSL](https://learn.microsoft.com/windows/wsl/install).

## Deploy

```bash
git clone https://github.com/apatel78/Lumaurel.git   # skip these two if you already have it
cd Lumaurel
deploy/setup.sh
```

The script:

1. checks your tools and signs you in to AWS
2. asks for your Neon connection string (in Neon, open the project and press **Connect**) and your time zone
3. makes the app's keys and saves everything in `deploy/production.env`
4. builds and deploys the app, and turns on the daily sync
5. offers to turn the app off if your AWS bill passes $1 in a month
6. prints a link to create your passkey

If it stops partway, fix what it says and run it again. It keeps what you already entered.

> [!IMPORTANT]
> Save a copy of `deploy/production.env` in your password manager. If you lose its `ENCRYPTION_KEY`, you have to
> link your banks again. The file is gitignored; never commit it.

Next, [connect your banks](banks.md).

## Later on

| | |
| --- | --- |
| **Update the app** | `git pull`, then `SKIP_TESTS=1 deploy/deploy.sh` |
| **Undo an update** | `deploy/deploy.sh --rollback VERSION` (each deploy prints the exact command) |
| **Change a setting** | Edit `deploy/production.env`, then `deploy/deploy.sh --env-only` |
| **See your address** | `deploy/deploy.sh --print-url` |
| **Cap your AWS bill** | `deploy/killswitch.sh`, or `LIMIT=5 deploy/killswitch.sh` for $5 |
| **Turn it back on after the cap** | `deploy/killswitch.sh --restore` |
| **Deploy on every push to your fork** | `deploy/github-deploy.sh` |

Without `SKIP_TESTS=1`, `deploy/deploy.sh` runs the tests first, which needs the [development setup](development.md).

AWS updates billing a few times a day, so the cap can take a few hours to notice.

## Backups

**Settings → Export Data → Download a backup** saves everything in one file, and Import Data restores it into any copy of the app.

`deploy/backup.sh` saves an encrypted copy of the database to your computer. It needs
[age](https://github.com/FiloSottile/age) and the Postgres client tools; the top of the script explains the setup.

## Do it by hand

The same steps as `deploy/setup.sh`:

```bash
aws login
aws configure set region us-east-1            # or the region closest to your database
cp deploy/production.env.example deploy/production.env
```

Fill in `deploy/production.env`. In Neon, turn **Connection pooling** off before you copy the connection string, and replace
its `?` and everything after with `?sslmode=verify-full`. Leave `APP_URL` blank: the first deploy fills it in. Then:

```bash
SKIP_TESTS=1 deploy/deploy.sh                 # prints your app's address
deploy/scheduler.sh                           # turns on the daily sync
echo "$(deploy/deploy.sh --print-url)/setup?token=$(grep '^SETUP_TOKEN=' deploy/production.env | cut -d= -f2)"
```

The daily sync runs around 3 AM, at a minute that's your copy's own. If a bank's service doesn't answer, it's asked twice more, a minute
apart, and once again about three hours later.

**Set up before January 2027?** Deploys don't change the schedule. Once the new version is live, run `deploy/scheduler.sh` one
more time to move off 3:00 exactly and add the later try. A schedule you chose yourself stays.
