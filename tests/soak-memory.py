import json
import statistics
from pathlib import Path

rows = [json.loads(line) for line in Path('measurements.jsonl').read_text().splitlines()]
for gen in sorted({r['generation'] for r in rows}):
    samples = [r for r in rows if r['generation'] == gen]
    start = samples[0]['s']
    print('Generation', gen, samples[0]['origin'], len(samples), 'samples')
    for product in ('azuniverse', 'azuifer', 'azforge'):
        rss = [(r['s']-start, int(line.split()[1])/1048576) for r in samples
               for line in r['processes'] if line.split()[0] == product]
        medians = []
        for t in range(0, 1200, 180):
            values = [m for s,m in rss if t <= s < t+180]
            if values:
                medians.append(round(statistics.median(values), 2))
        print(product, 'MiB start/middle/end', [round(rss[i][1], 2) for i in (0,len(rss)//2,-1)],
              '3-minute medians (last 2 min)', medians)
