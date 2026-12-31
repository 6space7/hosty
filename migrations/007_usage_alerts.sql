-- Channels that hear about outages also hear about disks and memory running out.
UPDATE notification_channels SET events=json_insert(events, '$[#]', 'usage')
  WHERE EXISTS (SELECT 1 FROM json_each(events) WHERE value='down');
