require "yaml"

workflow = YAML.safe_load(File.read(File.join(__dir__, "../../.github/workflows/release.yml")))
# Ruby's YAML 1.1 parser can interpret the GitHub Actions key `on` as true.
triggers = workflow.fetch("on") { workflow.fetch(true) }

pull_request = triggers.fetch("pull_request")
%w[main ai-main].each do |branch|
  abort "CI must run on pull requests targeting #{branch}" unless pull_request.fetch("branches").include?(branch)
end

abort "CI must run on pushes to main and ai-main only" unless triggers.fetch("push").fetch("branches") == %w[main ai-main]

puts "CI branch trigger checks passed"
