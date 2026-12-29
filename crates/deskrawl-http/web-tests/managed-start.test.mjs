import test from "node:test";
import assert from "node:assert/strict";
import { prepareStart, startProblem, preflight } from "../web/assets/managed-start.js";

const plan = {auto_execute:true,deep:{enabled:true,strategy:"single_map",primary_map_id:"Forest1"}};
const view = {state:{status:"paused"},settings:{deep:{enabled:false}},preview:{available:true},executor_status:{status:"available"}};

for(const status of ["paused","observing","stopped"]) {
  test("start selected map from "+status, async()=>{
    const calls=[];
    const api={post:async(path,data)=>{
      calls.push(path);
      return {state:{status:path.endsWith("/stop")?"stopped":"idle"},settings:data?.settings};
    }};
    await prepareStart(api,{...view,state:{status}},plan);
    assert.deepEqual(calls,[...(status==="observing"?["/managed/stop"]:[]),"/managed/reset","/managed"]);
  });
}
test("reject pending plan or missing map", async()=>{
  assert.match(startProblem(view,plan,[]),/地图不可用/);
  const api={post:async()=>({state:{status:"idle"},settings:plan,settings_pending:true})};
  await assert.rejects(prepareStart(api,view,plan),/未启动/);
});
test("connection changed before confirmation",async()=>{
  await assert.rejects(preflight({get:async()=>({game:{status:"connected",pid:2}})},plan,1),/连接已变化/);
});

import { routeMaps, targetText, lootText } from "../web/assets/managed-start.js";
const rift = {map_key:"MythicDungeon",map_type:"Mythic",is_mythic_map:true,
  eligible:true,material_ok:true,mythic_max_unlocked_tier:77,
  requirements:[{required:3,owned:360,item_name:"炼狱头骨",sufficient:true}]};
const once = {...plan.deep,primary_map_id:rift.map_key,priority:"none",
  mythic_start_tier:1,mythic_max_tier:1,stop_after_return_town:true};
test("神话单次挑战列出材料和层数，普通材料图不混入，可用英雄图纳入列表",()=>{
  const heroic = {map_key:"DesertHeroic",map_type:"Heroic",is_mythic_map:false,eligible:true,material_ok:true,name:"塔赞荒漠 (英雄)"};
  const maps=routeMaps({maps:[heroic,rift,{...rift,map_type:"Normal",is_mythic_map:false}]});
  assert.deepEqual(maps,[heroic,rift]);
  assert.equal(startProblem(view,{deep:once},maps),"");
  assert.equal(startProblem(view,{deep:{...plan.deep,primary_map_id:heroic.map_key}},maps),"");
  assert.match(targetText(once,maps),/第 1 层.*单次挑战.*3 个炼狱头骨.*360/);
});
test("神话未解锁层和材料不足时不进图",()=>{
  assert.match(startProblem(view,{deep:{...once,mythic_max_tier:78}},[rift]),/层数/);
  assert.match(startProblem(view,{deep:once},[{...rift,material_ok:false}]),/材料/);
  assert.match(startProblem(view,{deep:once},[{...rift,requirements:[]}]),/材料/);
});
test("战利品处理顺序随设置更新",()=>{
  const loot={pickup_in_field:true,field_pickup_threshold:1,pickup_ground:true,carriage_collect:true};
  assert.match(lootText(loot),/场中.*回城拾取.*收马车.*按规则保护.*其余存仓/);
  assert.match(lootText({...loot,disposition:{enabled:true}}),/按品质处理/);
});
test("保存结果缺少单次停止标记，不发起挑战",async()=>{
  const api={post:async()=>({state:{status:"idle"},settings:{...plan,deep:{...once,stop_after_return_town:false}}})};
  await assert.rejects(prepareStart(api,view,{...plan,deep:once}),/未启动/);
});
