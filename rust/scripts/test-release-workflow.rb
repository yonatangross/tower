# Run from ordinary CI so even a broken release trigger is caught.
# No network, build, upload or release credentials are needed.
require "yaml"

path = File.expand_path("../../.github/workflows/release-rust.yml", __dir__)
workflow = YAML.safe_load(File.read(path))
# The system Ruby can parse an unquoted YAML "on" key as true.
events = workflow.fetch("on") { workflow.fetch(true) }
paths = %w[rust/** scripts/demo-store.py .github/workflows/release-rust.yml]
%w[push pull_request].each do |event|
  filters = events.fetch(event)
  abort "#{event} must target main" unless filters.fetch("branches") == ["main"]
  abort "#{event} package coverage changed" unless filters.fetch("paths").sort == paths.sort
end
abort "missing manual version input" unless events.dig("workflow_dispatch", "inputs", "version")

jobs = workflow.fetch("jobs")
build = jobs.fetch("build")
abort "the build job must also run automatically" if build.key?("if")
steps = build.fetch("steps")
uploads = jobs.values.flat_map { |job| job.fetch("steps", []) }.select do |step|
  step["uses"].to_s.start_with?("actions/upload-artifact@")
end
abort "expected one archive upload in build" unless uploads.size == 1 && steps.include?(uploads.first)
upload = uploads.first
condition = "github.event_name == 'workflow_dispatch' && github.ref == 'refs/heads/main'"
abort "only manual runs on main may upload" unless upload["if"] == condition
files = upload.fetch("with").fetch("path").lines.map(&:strip)
abort "expected the app and checksum" unless files.sort == %w[dist/Tower-rs.app.zip dist/Tower-rs.app.zip.sha256]

package, smoke = %w[package-release test-package].map do |script|
  steps.index { |step| step["run"] == "/bin/bash rust/scripts/#{script}.sh" && !step.key?("if") }
end
unless package && smoke && package < smoke && smoke < steps.index(upload)
  abort "every run must package and check the app before the upload step"
end
puts "Rust release workflow checks passed"
