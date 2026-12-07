# Output storage

While a run is going, its output is kept in the database, so the run page can stream it.
When the run ends, OpSkills moves the output out of the database within a few seconds:

- **By default, to the data folder:** one compressed file per run, under `output/` next to
  the database (`output/<first 4 characters of the run id>/<run id>.jsonl.gz`). The
  database stays small and fast however much output your runs print.
- **Or to an S3-compatible bucket:** AWS S3, MinIO, Cloudflare R2, Backblaze B2 and
  others that speak the S3 API. The file is uploaded, then removed from the data folder.

Reading output works the same either way: the run page, search, filters, downloads and
the API fetch it from where it is. Output in the bucket is downloaded when someone opens
the run, and the copy stays in the data folder for an hour.

## Using a bucket

Server admins set it up under **Settings > Server > Output storage**.

1. Make a bucket and a key that can put, get and delete objects in it (see below).
2. Add the key as two shared secrets under **Vault > Shared**, for example
   `s3/ACCESS_KEY_ID` and `s3/SECRET_ACCESS_KEY`.
3. In **Settings > Server > Output storage**, choose **An S3-compatible bucket** and fill in:

   | Field | Example |
   |---|---|
   | Endpoint | `https://s3.us-east-1.amazonaws.com` (AWS), `https://<account id>.r2.cloudflarestorage.com` (R2), `https://s3.us-west-004.backblazeb2.com` (B2), `http://minio.internal:9000` (MinIO) |
   | Region | `us-east-1`; `auto` for R2; your MinIO region, often `us-east-1` |
   | Bucket | `acme-opskills-output` |
   | Prefix | `opskills/`: object names start with it |
   | Path-style addresses | On for MinIO and others that want the bucket in the path |
   | Access key id, secret access key | The shared secrets from step 2 |

4. Press **Test the bucket**: OpSkills stores a small object, reads it back and deletes
   it. Then **Save**.

From then on, every run's output goes to the bucket when the run ends, and output already
in the data folder follows, 50 runs every few seconds. The card shows how many runs'
output is where and how much space it takes.

If an upload fails (the bucket can't be reached, the key was revoked), the output stays
in the data folder, the card shows the error, and the upload is tried again every 5
minutes. The `opskills_output_uploads_total` [metric](metrics.md) counts uploads by
result.

The secrets the bucket uses can't be deleted while it's set up.

### A key for AWS S3

An IAM policy for a user or role that only reaches the prefix:

```json
{
  "Version": "2012-10-17",
  "Statement": [{
    "Effect": "Allow",
    "Action": ["s3:PutObject", "s3:GetObject", "s3:DeleteObject"],
    "Resource": "arn:aws:s3:::acme-opskills-output/opskills/*"
  }]
}
```

Keys from an instance role or other temporary credentials aren't supported yet: use an
access key.

### Going back to the data folder

Choose **This server's data folder** and press **Use the data folder again**. New output
then stays in the data folder. Output already in the bucket stays there and can be read
only while the bucket is set up; set it up again to read it.

## Deleting output

Deleting a run, [retention](history.md#how-long-runs-are-kept) removing runs or their
output, and deleting a workspace remove the files and objects too. If the bucket can't be
reached at that moment, the object stays and the server log says so; a lifecycle rule on
the bucket (for example, expire objects under `opskills/` after a year) cleans up
anything left behind.

## Backups

The data folder holds the database and the `output/` folder. Back up both to keep output;
leave `output/` out of backups if you only need the runs themselves, which then show no
output after a restore. Output in a bucket is backed up however you back up the bucket.

## Upgrading to 0.23.0

The first start of 0.23.0 moves the output of every ended run from the database to files,
after copying the database to `opskills.redb.schema-5-backup-<time>`, and then compacts
the database so it gives the space back. This takes a few seconds per hundred thousand
lines of output; the log reports how many runs moved and the database size before and
after. Make sure the data folder has room for the backup (the size of the database).

Older versions refuse the upgraded database. To go back, stop OpSkills, put the backup
back as `opskills.redb` keeping its owner (`cp -p`), and start the older version. Runs
from after the upgrade are missing then, as with any restore.

**Docker:**

```bash
docker stop opskills && docker rm opskills
docker run --rm -v opskills-data:/data busybox \
  sh -c 'cd /data && cp -p "$(ls opskills.redb.schema-5-backup-* | tail -1)" opskills.redb'
# then start opskills/opskills:0.22.0 with the same volume
```

**Debian/Ubuntu:**

```bash
sudo systemctl stop opskills
cd /var/lib/opskills && sudo cp -p "$(ls opskills.redb.schema-5-backup-* | tail -1)" opskills.redb
sudo apt install --allow-downgrades ./opskills_0.22.0_amd64.deb
sudo systemctl start opskills
```

Without `-p` the restored file belongs to root, and OpSkills, which runs as its own user,
can't open it.
