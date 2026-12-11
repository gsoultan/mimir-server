// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server, a server that trains, serves and manages mimir models,
// created and owned by Gembit Soultan Shirazi.
// It is free to use for personal and other noncommercial purposes, for
// nonprofits, and for companies with fewer than 100 people and under
// 1,000,000 USD in yearly revenue, under the PolyForm Noncommercial and
// PolyForm Small Business licenses. Any other use needs a commercial
// license from Gembit Soultan Shirazi. See the LICENSE and LICENSING.md files
// at the root of this repository.

package gpucloud

import (
	"cmp"
	"context"
	"crypto/sha256"
	"encoding/base64"
	"encoding/hex"
	"encoding/xml"
	"errors"
	"fmt"
	"io"
	"net/http"
	"net/url"
	"os"
	"slices"
	"strconv"
	"strings"
	"sync"
	"time"

	"github.com/aws/aws-sdk-go-v2/aws"
	v4 "github.com/aws/aws-sdk-go-v2/aws/signer/v4"
	awsconfig "github.com/aws/aws-sdk-go-v2/config"
	"github.com/aws/aws-sdk-go-v2/credentials"
)

// awsImage names AWS's Deep Learning Base AMI, which carries NVIDIA's
// driver and CUDA; the newest is used.
const awsImage = "Deep Learning Base OSS Nvidia Driver GPU AMI (Ubuntu 22.04) *"

// ec2Version is the EC2 Query API version the calls are written for.
const ec2Version = "2016-11-15"

// AWS is the Cloud on AWS EC2: an on-demand GPU instance from the Deep
// Learning Base AMI, booted with Machine.VMScript. It terminates itself
// when it powers off.
//
// It speaks EC2's Query API itself, for the four calls it makes, rather
// than through the AWS SDK's EC2 client: that client alone was a fifth of
// the server's binary. Credentials and request signing are the SDK's.
type AWS struct {
	mu      sync.Mutex
	clients map[[3]string]*ec2Client
	// endpoint, when set, replaces EC2's own, for tests.
	endpoint string
}

// NewAWS returns a Cloud on AWS EC2.
func NewAWS() *AWS { return &AWS{} }

// ec2Client calls EC2 in one region with one set of credentials.
type ec2Client struct {
	endpoint string
	region   string
	creds    aws.CredentialsProvider
	signer   *v4.Signer
	http     *http.Client
}

func (a *AWS) connect(ctx context.Context, c Config) (*ec2Client, error) {
	a.mu.Lock()
	defer a.mu.Unlock()
	key := [3]string{c.Region, c.TokenID, c.TokenSecret}
	if cl := a.clients[key]; cl != nil {
		return cl, nil
	}
	opts := []func(*awsconfig.LoadOptions) error{awsconfig.WithRegion(c.Region)}
	if c.TokenID != "" {
		opts = append(opts, awsconfig.WithCredentialsProvider(credentials.NewStaticCredentialsProvider(c.TokenID, c.TokenSecret, "")))
	}
	cfg, err := awsconfig.LoadDefaultConfig(ctx, opts...)
	if err != nil {
		return nil, err
	}
	if cfg.Region == "" {
		return nil, errors.New("choose the AWS region to start machines in")
	}
	cl := &ec2Client{
		endpoint: cmp.Or(a.endpoint, ec2Endpoint(cfg.Region)),
		region:   cfg.Region,
		creds:    cfg.Credentials,
		signer:   v4.NewSigner(),
		http:     &http.Client{Timeout: time.Minute},
	}
	if a.clients == nil {
		a.clients = map[[3]string]*ec2Client{}
	}
	a.clients[key] = cl
	return cl, nil
}

// ec2Endpoint is EC2's address in region, or the one AWS_ENDPOINT_URL_EC2
// or AWS_ENDPOINT_URL names, as the SDK would use.
func ec2Endpoint(region string) string {
	if e := cmp.Or(os.Getenv("AWS_ENDPOINT_URL_EC2"), os.Getenv("AWS_ENDPOINT_URL")); e != "" {
		return e
	}
	suffix := "amazonaws.com"
	if strings.HasPrefix(region, "cn-") {
		suffix = "amazonaws.com.cn"
	}
	return "https://ec2." + region + "." + suffix + "/"
}

// ec2Error is an error EC2 answered with.
type ec2Error struct {
	Code, Message string
}

func (e *ec2Error) Error() string { return e.Code + ": " + e.Message }

// call makes one EC2 Query API call, action with params, and decodes its
// answer into out.
func (cl *ec2Client) call(ctx context.Context, action string, params url.Values, out any) error {
	params.Set("Action", action)
	params.Set("Version", ec2Version)
	body := params.Encode()
	req, err := http.NewRequestWithContext(ctx, http.MethodPost, cl.endpoint, strings.NewReader(body))
	if err != nil {
		return err
	}
	req.Header.Set("Content-Type", "application/x-www-form-urlencoded; charset=utf-8")
	creds, err := cl.creds.Retrieve(ctx)
	if err != nil {
		return fmt.Errorf("AWS credentials: %w", err)
	}
	sum := sha256.Sum256([]byte(body))
	if err := cl.signer.SignHTTP(ctx, creds, req, hex.EncodeToString(sum[:]), "ec2", cl.region, time.Now()); err != nil {
		return err
	}
	res, err := cl.http.Do(req)
	if err != nil {
		return err
	}
	defer res.Body.Close()
	// Answers are small; a describe of many instances stays well under this.
	b, err := io.ReadAll(io.LimitReader(res.Body, 16<<20))
	if err != nil {
		return err
	}
	if res.StatusCode != http.StatusOK {
		var e struct {
			Errors []ec2Error `xml:"Errors>Error"`
		}
		if xml.Unmarshal(b, &e) == nil && len(e.Errors) > 0 {
			return &e.Errors[0]
		}
		return fmt.Errorf("AWS answered %s", res.Status)
	}
	if out == nil {
		return nil
	}
	return xml.Unmarshal(b, out)
}

// ec2Image is the part of an image the server reads.
type ec2Image struct {
	ImageID        string      `xml:"imageId"`
	CreationDate   string      `xml:"creationDate"`
	RootDeviceName string      `xml:"rootDeviceName"`
	BlockDevices   []ec2Device `xml:"blockDeviceMapping>item"`
}

// ec2Device is one of an image's disks.
type ec2Device struct {
	DeviceName string `xml:"deviceName"`
	VolumeSize int32  `xml:"ebs>volumeSize"`
}

// ec2Instance is the part of an instance the server reads.
type ec2Instance struct {
	InstanceID string `xml:"instanceId"`
	State      string `xml:"instanceState>name"`
}

// filters adds EC2's Filter.N.Name and Filter.N.Value.M parameters.
func filters(p url.Values, fs ...[2]string) {
	for i, f := range fs {
		n := strconv.Itoa(i + 1)
		p.Set("Filter."+n+".Name", f[0])
		p.Set("Filter."+n+".Value.1", f[1])
	}
}

func (a *AWS) Start(ctx context.Context, c Config, m Machine) (string, error) {
	cl, err := a.connect(ctx, c)
	if err != nil {
		return "", err
	}
	p := url.Values{"Owner.1": {"amazon"}}
	filters(p, [2]string{"name", awsImage}, [2]string{"architecture", "x86_64"}, [2]string{"state", "available"})
	var imgs struct {
		Images []ec2Image `xml:"imagesSet>item"`
	}
	if err := cl.call(ctx, "DescribeImages", p, &imgs); err != nil {
		return "", awsError(err)
	}
	ami, ok := newestImage(imgs.Images)
	if !ok {
		return "", fmt.Errorf("AWS has no Deep Learning Base AMI in %s", c.Region)
	}
	var out struct {
		Instances []ec2Instance `xml:"instancesSet>item"`
	}
	if err := cl.call(ctx, "RunInstances", runInput(m, ami), &out); err != nil {
		return "", awsError(err)
	}
	if len(out.Instances) == 0 || out.Instances[0].InstanceID == "" {
		return "", errors.New("AWS gave no instance id")
	}
	return out.Instances[0].InstanceID, nil
}

// newestImage returns the image made last.
func newestImage(imgs []ec2Image) (ec2Image, bool) {
	if len(imgs) == 0 {
		return ec2Image{}, false
	}
	return slices.MaxFunc(imgs, func(a, b ec2Image) int {
		return strings.Compare(a.CreationDate, b.CreationDate)
	}), true
}

// runInput asks for one instance of m from image ami, with a root disk of
// at least 100 GB for the program, datasets and checkpoints.
func runInput(m Machine, ami ec2Image) url.Values {
	size := int32(100)
	for _, b := range ami.BlockDevices {
		if b.DeviceName == ami.RootDeviceName {
			size = max(size, b.VolumeSize)
		}
	}
	p := url.Values{
		"ImageId":      {ami.ImageID},
		"InstanceType": {m.GPU},
		"MinCount":     {"1"},
		"MaxCount":     {"1"},
		"UserData":     {base64.StdEncoding.EncodeToString([]byte(m.VMScript()))},
		// Powering off, when the worker stops or the time is up, ends it.
		"InstanceInitiatedShutdownBehavior":            {"terminate"},
		"BlockDeviceMapping.1.DeviceName":              {ami.RootDeviceName},
		"BlockDeviceMapping.1.Ebs.VolumeSize":          {strconv.Itoa(int(size))},
		"BlockDeviceMapping.1.Ebs.VolumeType":          {"gp3"},
		"BlockDeviceMapping.1.Ebs.DeleteOnTermination": {"true"},
		"MetadataOptions.HttpTokens":                   {"required"},
	}
	for i, kind := range []string{"instance", "volume"} {
		s := "TagSpecification." + strconv.Itoa(i+1) + "."
		p.Set(s+"ResourceType", kind)
		p.Set(s+"Tag.1.Key", tag)
		p.Set(s+"Tag.1.Value", m.WorkerID)
		p.Set(s+"Tag.2.Key", "Name")
		p.Set(s+"Tag.2.Value", m.Name)
	}
	return p
}

// describe returns the instances EC2 lists for p.
func (cl *ec2Client) describe(ctx context.Context, p url.Values) ([]ec2Instance, error) {
	var out struct {
		Reservations []struct {
			Instances []ec2Instance `xml:"instancesSet>item"`
		} `xml:"reservationSet>item"`
	}
	if err := cl.call(ctx, "DescribeInstances", p, &out); err != nil {
		return nil, err
	}
	var all []ec2Instance
	for _, r := range out.Reservations {
		all = append(all, r.Instances...)
	}
	return all, nil
}

func (a *AWS) Exited(ctx context.Context, c Config, id string) (bool, int, error) {
	cl, err := a.connect(ctx, c)
	if err != nil {
		return false, 0, err
	}
	ins, err := cl.describe(ctx, url.Values{"InstanceId.1": {id}})
	if isAWSNotFound(err) {
		return true, -1, nil
	}
	if err != nil {
		return false, 0, awsError(err)
	}
	for _, in := range ins {
		if in.State == "" {
			continue
		}
		switch in.State {
		case "shutting-down", "terminated", "stopping", "stopped":
			return true, -1, nil
		}
		return false, 0, nil
	}
	return true, -1, nil
}

func (a *AWS) Stop(ctx context.Context, c Config, id string) error {
	cl, err := a.connect(ctx, c)
	if err != nil {
		return err
	}
	err = cl.call(ctx, "TerminateInstances", url.Values{"InstanceId.1": {id}}, nil)
	if isAWSNotFound(err) {
		return nil
	}
	return awsError(err)
}

func (a *AWS) Find(ctx context.Context, c Config, workerID string) (string, error) {
	cl, err := a.connect(ctx, c)
	if err != nil {
		return "", err
	}
	p := url.Values{}
	filters(p, [2]string{"tag:" + tag, workerID})
	p.Set("Filter.2.Name", "instance-state-name")
	p.Set("Filter.2.Value.1", "pending")
	p.Set("Filter.2.Value.2", "running")
	ins, err := cl.describe(ctx, p)
	if err != nil {
		return "", awsError(err)
	}
	for _, in := range ins {
		return in.InstanceID, nil
	}
	return "", nil
}

func isAWSNotFound(err error) bool {
	var ae *ec2Error
	return errors.As(err, &ae) && ae.Code == "InvalidInstanceID.NotFound"
}

// awsError keeps what AWS said and drops the request details.
func awsError(err error) error {
	var ae *ec2Error
	if errors.As(err, &ae) {
		if ae.Code == "VcpuLimitExceeded" {
			return fmt.Errorf("%s: ask AWS to raise the account's quota for G instances under Service Quotas → Amazon EC2 → Running On-Demand G and VT instances", ae.Message)
		}
		return fmt.Errorf("%s: %s", ae.Code, ae.Message)
	}
	return err
}
