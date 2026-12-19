import {test,expect} from 'bun:test';
import {Database} from 'bun:sqlite';
import {queryEvents,exportEvents,parseLogQuery} from '../backend/logbook';

test('export event pages and both log formats for SQLx comparison',async()=>{
  const target=process.env.PG_PARITY_DIR;
  const db=new Database(target?target+'/events.sqlite':':memory:',{create:true});
  db.exec('CREATE TABLE events(id INTEGER PRIMARY KEY,time INTEGER,level TEXT,source TEXT,message TEXT,detail TEXT)');
  const insert=db.prepare('INSERT INTO events(time,level,source,message,detail) VALUES (?,?,?,?,?)');
  for(let i=0;i<12;i++){
    insert.run(1700000000000+i,['info','warn','error'][i%3],['gateway','routes'][i%2],
      i===5?'100%_done\\ok':'event '+i,[null,'false','0','{"key":"模型"}','malformed'][i%5]);
  }
  const filters=['','limit=3','limit=2&before=8','limit=2&after=3&before=8',
    'level=warn&source=gateway','from=1700000000001&to=1700000000005',
    'q=100%25_done%5Cok','q=模型','level=BAD&limit=9999','q=missing',
    'source=gateway,routes&level=info,error','q=event&source=routes&after=5&limit=1'];
  const cases=filters.map(search=>{
    const filter=parseLogQuery(new URLSearchParams(search));
    return {filter,page:queryEvents(filter,db),text:exportEvents(filter,'txt',db),ndjson:exportEvents(filter,'json',db)};
  });
  expect(cases[3].page.entries.map(row=>row.id)).toEqual([5,4]);
  expect(cases[6].page.total).toBe(1);
  expect(cases[9].text).toBe('');
  db.close();
  if(target)await Bun.write(target+'/events.json',JSON.stringify(cases));
});
