// No tonumber(revision): Redis Lua numbers cannot exactly represent all u64.
// All type/format/revision(+1)/size checks precede one HSET on each accepted path.
// No EXPIRE, secondary authoritative index, or post-write state mutation.
pub(crate) const READ: &str = r"
local kind = redis.call('TYPE', KEYS[1]).ok
if kind == 'none' then return {1} end
if kind ~= 'hash' or redis.call('HLEN', KEYS[1]) ~= 4 then return {3} end
if redis.call('PTTL', KEYS[1]) ~= -1 then return {3} end
local deployment = redis.call('HGET', KEYS[1], 'deployment')
local format = redis.call('HGET', KEYS[1], 'format')
local revision = redis.call('HGET', KEYS[1], 'revision')
if deployment ~= ARGV[1] or format ~= ARGV[2] or not revision then return {3} end
if redis.call('HSTRLEN', KEYS[1], 'payload') > tonumber(ARGV[3]) then return {3} end
local payload = redis.call('HGET', KEYS[1], 'payload')
if not payload or string.len(payload) == 0 then return {3} end
return {0, revision, payload}
";

pub(crate) const CAS: &str = r"
local U64_MAX = '18446744073709551615'
local function is_valid_u64_pos(s)
  if type(s) ~= 'string' then return false end
  local n = string.len(s)
  if n == 0 or n > 20 then return false end
  if not string.find(s, '^[1-9][0-9]*$') then return false end
  if n == 20 and s > U64_MAX then return false end
  return true
end
local function inc_dec(s)
  if not is_valid_u64_pos(s) or s == U64_MAX then return nil end
  local n = string.len(s)
  local out = {}
  local carry = 1
  for i = n, 1, -1 do
    local d = string.byte(s, i) - 48 + carry
    if d == 10 then
      out[i] = '0'
      carry = 1
    else
      out[i] = string.char(48 + d)
      carry = 0
    end
  end
  local joined = table.concat(out, '', 1, n)
  if carry == 1 then return '1' .. joined end
  return joined
end
local kind = redis.call('TYPE', KEYS[1]).ok
if string.len(ARGV[5]) == 0 or string.len(ARGV[5]) > tonumber(ARGV[6]) then return 3 end
if ARGV[3] == '' then
  if ARGV[4] ~= '1' then return 3 end
  if kind ~= 'none' then return 2 end
else
  local expected_next = inc_dec(ARGV[3])
  if not expected_next or ARGV[4] ~= expected_next then return 3 end
  if kind == 'none' then return 1 end
  if kind ~= 'hash' or redis.call('HLEN', KEYS[1]) ~= 4 then return 3 end
  if redis.call('HGET', KEYS[1], 'deployment') ~= ARGV[1] then return 3 end
  if redis.call('HGET', KEYS[1], 'format') ~= ARGV[2] then return 3 end
  if redis.call('HGET', KEYS[1], 'revision') ~= ARGV[3] then return 4 end
  if redis.call('HSTRLEN', KEYS[1], 'payload') > tonumber(ARGV[6]) then return 3 end
  if redis.call('HGET', KEYS[1], 'payload') ~= ARGV[7] then return 3 end
  if redis.call('PTTL', KEYS[1]) ~= -1 then return 3 end
end
if ARGV[3] ~= '' and ARGV[5] == ARGV[7] then
  -- The full old payload and metadata were checked above. A NEW revision is
  -- still written and durably acknowledged; do not append the unchanged
  -- envelope to the AOF on every authorization/recovery confirmation.
  redis.call('HSET', KEYS[1], 'revision', ARGV[4])
else
  redis.call('HSET', KEYS[1], 'deployment', ARGV[1], 'format', ARGV[2],
    'revision', ARGV[4], 'payload', ARGV[5])
end
return 0
";
